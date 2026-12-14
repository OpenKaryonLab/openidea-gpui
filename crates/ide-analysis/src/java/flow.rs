//! Local definitions, arguments and direct calls, keyed by declaration rather
//! than spelling. No virtual dispatch or guessing between overloads.
use super::*;
use std::collections::BTreeSet;
use std::path::Path;

type Key = (String, String, usize);
type Id = usize;
type Definitions = BTreeMap<usize, BTreeSet<Id>>;

struct Method {
    parameters: Vec<Id>,
    returns: Vec<Id>,
}

#[derive(Default)]
pub(super) struct Graph {
    nodes: Vec<Step>,
    edges: BTreeMap<Id, BTreeSet<Id>>,
    methods: BTreeMap<Key, Vec<Method>>,
    calls: Vec<(Key, Id, Vec<Id>)>,
    unresolved: BTreeSet<Id>,
    /// Vertices of the current method's syntax nodes. A loop body is walked twice.
    seen: BTreeMap<usize, Id>,
}

/// Where the walk is in a node: entering or leaving it, or between the parts of
/// a statement whose parts do not run one after the other.
#[derive(Clone, Copy)]
enum Phase {
    Enter,
    Exit,
    Then,
    Else,
    Head,
    Continued,
    Again,
    Case,
    CaseEnd,
    Caught,
    Catch,
    CatchEnd,
    Finally,
    FinallyAgain,
}

/// Definitions saved at a branch point (`before`), joined where branches meet (`out`, also
/// where a `break` or `yield` lands), and carried to the next part (`next`: a fall-through case,
/// a catch, a loop's second pass). A loop joins `continued` after its body; a try sends `jumps`
/// (target, continues) on once its finally block has run.
#[derive(Default)]
struct Region {
    before: Definitions,
    out: Definitions,
    next: Option<Definitions>,
    continued: Definitions,
    jumps: Vec<(usize, bool)>,
}

fn join(into: &mut Definitions, from: &Definitions) {
    for (id, sources) in from {
        into.entry(*id).or_default().extend(sources);
    }
}

/// An exception can leave a try block after any assignment, so each enclosing try
/// collects every definition made inside it.
fn define(defs: &mut Definitions, tries: &mut [Definitions], at: usize, v: Id) {
    defs.insert(at, BTreeSet::from([v]));
    for collected in tries {
        collected.entry(at).or_default().insert(v);
    }
}

const LOOPS: &[&str] = &["while_statement", "do_statement", "for_statement", "enhanced_for_statement"];
const TRIES: &[&str] = &["try_statement", "try_with_resources_statement"];

/// The parts of a loop that run once, then those that repeat, in the order they run.
fn loop_parts(n: Node<'_>) -> (Vec<Node<'_>>, Vec<Node<'_>>) {
    let field = |name| n.children_by_field_name(name, &mut n.walk()).collect::<Vec<_>>();
    match n.kind() {
        "for_statement" => (field("init"), [field("condition"), field("body"), field("update")].concat()),
        "enhanced_for_statement" => {
            let value = n.child_by_field_name("value");
            (value.into_iter().collect(), children(n).into_iter().filter(|c| Some(*c) != value).collect())
        }
        "do_statement" => (vec![], [field("body"), field("condition")].concat()),
        _ => (vec![], children(n)),
    }
}

/// The repeating parts of a loop, with the point a `continue` returns to after the body.
fn repeat(n: Node<'_>) -> Vec<(Node<'_>, Phase)> {
    let body = n.child_by_field_name("body");
    let mut plan = vec![];
    for part in loop_parts(n).1 {
        plan.push((part, Phase::Enter));
        if Some(part) == body {
            plan.push((n, Phase::Continued));
        }
    }
    plan
}

/// The statement a `break`, `continue` or `yield` leaves, and whether it continues that loop.
fn jump_target<'a>(jump: Node<'a>, src: &str) -> Option<(Node<'a>, bool)> {
    let label = children(jump).into_iter().find(|c| c.kind() == "identifier").map(|c| text(c, src));
    let continues = jump.kind() == "continue_statement";
    let mut at = jump;
    while let Some(p) = at.parent() {
        let k = p.kind();
        if METHODS.contains(&k) || TYPES.contains(&k) || k == "lambda_expression" {
            return None;
        }
        let hit = match label {
            Some(l) => k == "labeled_statement" && children(p).first().is_some_and(|c| text(*c, src) == l),
            None if jump.kind() == "yield_statement" => k == "switch_expression",
            None => LOOPS.contains(&k) || (!continues && k == "switch_expression"),
        };
        if hit {
            if label.is_some() && continues {
                return children(p).last().copied().filter(|l| LOOPS.contains(&l.kind())).map(|l| (l, true));
            }
            return Some((p, continues));
        }
        at = p;
    }
    None
}

/// Joins the definitions of a jump from `from` into `target`, or hands them to the first try
/// on the way whose finally block runs before the jump lands.
fn send(regions: &mut BTreeMap<usize, Region>, from: Node<'_>, target: usize, continues: bool, defs: &Definitions) {
    let mut at = from;
    while let Some(p) = at.parent() {
        if p.id() == target {
            break;
        }
        if TRIES.contains(&p.kind())
            && at.kind() != "finally_clause"
            && children(p).iter().any(|c| c.kind() == "finally_clause")
        {
            regions.entry(p.id()).or_default().jumps.push((target, continues));
            return;
        }
        at = p;
    }
    let region = regions.entry(target).or_default();
    join(if continues { &mut region.continued } else { &mut region.out }, defs);
}

impl Graph {
    fn node(&mut self, unit: &Unit<'_>, n: Node<'_>) -> Id {
        if let Some(&id) = self.seen.get(&n.id()) {
            return id;
        }
        let label = text(n, unit.source).split_whitespace().collect::<Vec<_>>().join(" ");
        self.nodes.push(unit.step(n, label.chars().take(140).collect()));
        self.seen.insert(n.id(), self.nodes.len() - 1);
        self.nodes.len() - 1
    }

    fn opaque(&mut self, unit: &Unit<'_>, n: Node<'_>) -> Id {
        let v = self.node(unit, n);
        self.unresolved.insert(v);
        v
    }

    fn link(&mut self, from: Id, to: Id) {
        if from != to {
            self.edges.entry(from).or_default().insert(to);
        }
    }

    pub(super) fn visit(&mut self, unit: &Unit<'_>, root: Node<'_>, cancel: &CancellationToken) {
        let src = unit.source;
        let bindings = Bindings::collect(root, src, cancel);
        for method in descendants(root, cancel).filter(|n| METHODS.contains(&n.kind())) {
            let Some(owner) = parent(method, TYPES).and_then(|p| unit.qualified_type(p)) else { continue };
            let Some(name) = method.child_by_field_name("name") else { continue };
            let Some(params) = method.child_by_field_name("parameters") else { continue };
            self.seen.clear();
            let mut data = Method { parameters: vec![], returns: vec![] };
            let mut defs = Definitions::new();
            for p in children(params) {
                if let Some(id) = p.child_by_field_name("name") {
                    let vertex = self.node(unit, id);
                    data.parameters.push(vertex);
                    defs.insert(id.start_byte(), BTreeSet::from([vertex]));
                }
            }
            let Some(body) = method.child_by_field_name("body") else { continue };
            let mut stack = vec![(body, Phase::Enter)];
            let mut values = BTreeMap::new();
            let mut regions = BTreeMap::<usize, Region>::new();
            let mut tries = Vec::<Definitions>::new();
            let mut called = BTreeSet::new();
            let enter = |c| (c, Phase::Enter);
            while let Some((n, phase)) = stack.pop() {
                if cancel.is_cancelled() {
                    return;
                }
                match phase {
                    Phase::Exit => {}
                    Phase::Enter => {
                        if METHODS.contains(&n.kind()) || TYPES.contains(&n.kind()) {
                            continue;
                        }
                        if matches!(n.kind(), "lambda_expression" | "method_reference") {
                            // Runs later, if at all: nothing here flows into it.
                            values.insert(n.id(), self.opaque(unit, n));
                            continue;
                        }
                        let mut plan = vec![];
                        match n.kind() {
                            "if_statement" => {
                                plan.extend(n.child_by_field_name("condition").map(enter));
                                plan.push((n, Phase::Then));
                                plan.extend(n.child_by_field_name("consequence").map(enter));
                                plan.push((n, Phase::Else));
                                plan.extend(n.child_by_field_name("alternative").map(enter));
                            }
                            k if LOOPS.contains(&k) => {
                                plan.extend(loop_parts(n).0.into_iter().map(enter));
                                plan.push((n, Phase::Head));
                                plan.extend(repeat(n));
                                plan.push((n, Phase::Again));
                            }
                            "switch_expression" => {
                                plan.extend(n.child_by_field_name("condition").map(enter));
                                plan.push((n, Phase::Head));
                                for case in n.child_by_field_name("body").map(children).unwrap_or_default() {
                                    plan.extend([(n, Phase::Case), (case, Phase::Enter), (case, Phase::CaseEnd)]);
                                }
                            }
                            k if TRIES.contains(&k) => {
                                plan.push((n, Phase::Head));
                                plan.extend(n.child_by_field_name("resources").map(enter));
                                plan.extend(n.child_by_field_name("body").map(enter));
                                plan.push((n, Phase::Caught));
                                for c in children(n).into_iter().filter(|c| c.kind() == "catch_clause") {
                                    plan.extend([(n, Phase::Catch), (c, Phase::Enter), (n, Phase::CatchEnd)]);
                                }
                                plan.push((n, Phase::Finally));
                            }
                            // Labels are not values.
                            "break_statement" | "continue_statement" => {}
                            "labeled_statement" => plan.extend(children(n).into_iter().skip(1).map(enter)),
                            _ => plan.extend(children(n).into_iter().map(enter)),
                        }
                        plan.push((n, Phase::Exit));
                        stack.extend(plan.into_iter().rev());
                        continue;
                    }
                    Phase::CaseEnd => {
                        let Some(switch) = n.parent().and_then(|b| b.parent()) else { continue };
                        let last_case = n.parent().and_then(|b| children(b).last().copied()) == Some(n);
                        let region = regions.entry(switch.id()).or_default();
                        // A case that ends in a jump has nothing left to fall through with.
                        if n.kind() == "switch_block_statement_group" && !last_case {
                            region.next = Some(defs.clone());
                        } else {
                            join(&mut region.out, &defs);
                        }
                        continue;
                    }
                    control => {
                        let region = regions.entry(n.id()).or_default();
                        match control {
                            Phase::Then => {
                                *region = Region { before: defs.clone(), ..Default::default() };
                                continue;
                            }
                            Phase::Else => {
                                region.out = std::mem::replace(&mut defs, region.before.clone());
                                continue;
                            }
                            Phase::Head => {
                                *region = Region { before: defs.clone(), ..Default::default() };
                                if TRIES.contains(&n.kind()) {
                                    tries.push(Definitions::new());
                                }
                                continue;
                            }
                            Phase::Continued => {
                                join(&mut defs, &region.continued);
                                continue;
                            }
                            Phase::Again => {
                                // One more pass from the entry joined with the end of the first
                                // reaches every assignment a read in the loop can see.
                                if region.next.is_none() {
                                    join(&mut defs, &region.before);
                                    region.before = defs.clone();
                                    region.next = Some(Definitions::new());
                                    stack.push((n, Phase::Again));
                                    stack.extend(repeat(n).into_iter().rev());
                                }
                                continue;
                            }
                            Phase::Case => {
                                defs = region.before.clone();
                                if let Some(fall) = region.next.take() {
                                    join(&mut defs, &fall);
                                }
                                continue;
                            }
                            Phase::Caught => {
                                region.out = defs.clone();
                                let mut caught = region.before.clone();
                                join(&mut caught, tries.last().unwrap_or(&Definitions::new()));
                                region.next = Some(caught);
                                continue;
                            }
                            Phase::Catch => {
                                defs = region.next.clone().unwrap_or_default();
                                continue;
                            }
                            Phase::CatchEnd => {
                                join(&mut region.out, &defs);
                                continue;
                            }
                            Phase::Finally => {
                                let thrown = tries.pop().unwrap_or_default();
                                // First as an exception leaves the try or a catch, then after normal completion.
                                if let Some(f) = children(n).into_iter().find(|c| c.kind() == "finally_clause") {
                                    defs = region.before.clone();
                                    join(&mut defs, &thrown);
                                    stack.extend([(n, Phase::FinallyAgain), (f, Phase::Enter)]);
                                } else {
                                    defs = std::mem::take(&mut region.out);
                                }
                                continue;
                            }
                            Phase::FinallyAgain => {
                                // `defs` is where the finally block ends: jumps through it land from there.
                                let jumps = std::mem::take(&mut region.jumps);
                                let normal = std::mem::take(&mut region.out);
                                for (target, continues) in jumps {
                                    send(&mut regions, n, target, continues, &defs);
                                }
                                defs = normal;
                                stack.extend(children(n).into_iter().find(|c| c.kind() == "finally_clause").map(enter));
                                continue;
                            }
                            Phase::Enter | Phase::Exit | Phase::CaseEnd => {}
                        }
                        continue;
                    }
                }
                let region = regions.remove(&n.id()).unwrap_or_default();
                match n.kind() {
                    "if_statement" | "labeled_statement" | "do_statement" => join(&mut defs, &region.out),
                    k if LOOPS.contains(&k) => {
                        join(&mut defs, &region.before);
                        join(&mut defs, &region.out);
                    }
                    "break_statement" | "continue_statement" | "yield_statement" => {
                        if let Some((target, continues)) = jump_target(n, src) {
                            send(&mut regions, n, target.id(), continues, &defs);
                        }
                        defs.clear();
                    }
                    "return_statement" | "throw_statement" => defs.clear(),
                    "switch_expression" => {
                        let default = children(n.child_by_field_name("body").unwrap_or(n)).into_iter().any(|case| {
                            children(case).into_iter().any(|label| {
                                label.kind() == "switch_label"
                                    && text(label, src)
                                        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                                        .any(|w| w == "default")
                            })
                        });
                        defs = region.out;
                        if !default {
                            join(&mut defs, &region.before);
                        }
                    }
                    _ => {}
                }
                let value = |n: Node<'_>| values.get(&n.id()).copied();
                let field = |name: &str| n.child_by_field_name(name).and_then(value);
                let id = match n.kind() {
                    "identifier" => {
                        let is_label = n.parent().is_some_and(|p| {
                            matches!(p.kind(), "method_invocation" | "field_access")
                                && p.child_by_field_name("object") != Some(n)
                        });
                        let Some(decl) = bindings.lookup(text(n, src), n.start_byte()) else {
                            // A name declared elsewhere, such as an inherited field or a static import.
                            if !is_label && n.parent().is_some_and(|p| VALUES.contains(&p.kind())) {
                                values.insert(n.id(), self.opaque(unit, n));
                            }
                            continue;
                        };
                        if is_label {
                            continue;
                        }
                        let v = self.node(unit, n);
                        if decl.at == n.start_byte() {
                            define(&mut defs, &mut tries, decl.at, v);
                            let Some(p) = n.parent() else { continue };
                            match p.kind() {
                                "instanceof_expression" => {
                                    if let Some(from) = p.child_by_field_name("left").and_then(value) {
                                        self.link(from, v);
                                    }
                                }
                                // An element of a collection or array, or a thrown exception.
                                "enhanced_for_statement" | "catch_formal_parameter" => {
                                    self.unresolved.insert(v);
                                    if let Some(from) = p.child_by_field_name("value").and_then(value) {
                                        self.link(from, v);
                                    }
                                }
                                _ => {}
                            }
                        } else if n.parent().is_some_and(|p| {
                            p.child_by_field_name("left") == Some(n)
                                && p.kind() == "assignment_expression"
                                && p.child_by_field_name("operator").is_some_and(|op| op.kind() == "=")
                        }) {
                            // RHS still sees the preceding definition.
                        } else if let Some(sources) = defs.get(&decl.at) {
                            for &from in sources {
                                self.link(from, v);
                            }
                        } else {
                            self.unresolved.insert(v);
                        }
                        v
                    }
                    "variable_declarator" | "resource" => {
                        let Some(to) = field("name") else { continue };
                        if let Some(from) = field("value") {
                            self.link(from, to);
                        }
                        to
                    }
                    "assignment_expression" => {
                        let (Some(left), Some(to), Some(from)) =
                            (n.child_by_field_name("left"), field("left"), field("right"))
                        else {
                            continue;
                        };
                        self.link(from, to);
                        if let Some(d) = bindings.lookup(text(left, src), left.start_byte()) {
                            define(&mut defs, &mut tries, d.at, to);
                        }
                        to
                    }
                    "return_statement" => {
                        let Some(from) = n.named_child(0).and_then(value) else { continue };
                        let v = self.node(unit, n);
                        self.link(from, v);
                        if !data.returns.contains(&v) {
                            data.returns.push(v);
                        }
                        v
                    }
                    "method_invocation" => {
                        let Some(name) = n.child_by_field_name("name") else { continue };
                        let Some(args) = n.child_by_field_name("arguments") else { continue };
                        let v = self.node(unit, n);
                        let args = children(args)
                            .into_iter()
                            .map(|arg| value(arg).unwrap_or_else(|| self.node(unit, arg)))
                            .collect::<Vec<_>>();
                        let receiver = n.child_by_field_name("object").map(|r| text(r, src));
                        let target = match receiver {
                            None | Some("this") => Some(owner.clone()),
                            Some(ty)
                                if ty.rsplit('.').next().is_some_and(|s| s.starts_with(char::is_uppercase))
                                    && bindings
                                        .lookup(ty.split('.').next().unwrap_or(""), n.start_byte())
                                        .is_none() =>
                            {
                                Some(unit.imports.exact.get(ty).cloned().unwrap_or_else(|| unit.imports.qualified(ty)))
                            }
                            _ => None,
                        };
                        if let Some(target) = target {
                            if called.insert(v) {
                                self.calls.push(((target, text(name, src).into(), args.len()), v, args));
                            }
                        } else {
                            self.unresolved.insert(v);
                            if let Some(receiver) = field("object") {
                                self.link(receiver, v);
                            }
                            for arg in args {
                                self.link(arg, v);
                            }
                        }
                        v
                    }
                    "instanceof_expression" => {
                        let v = self.node(unit, n);
                        if let Some(from) = field("left") {
                            self.link(from, v);
                        }
                        v
                    }
                    "binary_expression"
                    | "unary_expression"
                    | "ternary_expression"
                    | "cast_expression"
                    | "parenthesized_expression"
                    | "update_expression" => {
                        let v = self.node(unit, n);
                        for child in children(n) {
                            if n.child_by_field_name("condition") == Some(child) {
                                continue;
                            }
                            if let Some(from) = value(child) {
                                self.link(from, v)
                            }
                        }
                        if n.kind() == "update_expression"
                            && let Some(target) = n.named_child(0)
                            && let Some(d) = bindings.lookup(text(target, src), target.start_byte())
                        {
                            define(&mut defs, &mut tries, d.at, v);
                        }
                        v
                    }
                    // Heap reads and values this analysis does not follow.
                    "array_access"
                    | "field_access"
                    | "array_creation_expression"
                    | "array_initializer"
                    | "switch_expression" => {
                        let v = self.opaque(unit, n);
                        for child in children(n) {
                            if let Some(from) = value(child) {
                                self.link(from, v)
                            }
                        }
                        v
                    }
                    k if k.ends_with("_literal") || matches!(k, "true" | "false" | "object_creation_expression") => {
                        self.node(unit, n)
                    }
                    _ => continue,
                };
                values.insert(n.id(), id);
            }
            self.methods.entry((owner, text(name, src).into(), data.parameters.len())).or_default().push(data);
        }
    }

    pub(super) fn trace(
        mut self,
        path: &Path,
        caret: Pos,
        forward: bool,
        cancel: &CancellationToken,
    ) -> IdeResult<Report> {
        // Pair a parameter and result with the same invocation. Following id(1)
        // through a shared method must not pick up arguments from a later id(2).
        use std::rc::Rc;
        struct Frame(Id, Option<Rc<Frame>>);
        let mut enter = BTreeMap::new();
        let mut exit = BTreeMap::new();
        for (key, call, args) in std::mem::take(&mut self.calls) {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            if let Some([method]) = self.methods.get(&key).map(Vec::as_slice) {
                for (&arg, &param) in args.iter().zip(&method.parameters) {
                    self.edges.entry(arg).or_default().insert(param);
                    if forward {
                        enter.insert((arg, param), call);
                    } else {
                        exit.insert((param, arg), call);
                    }
                }
                for &from in &method.returns {
                    self.edges.entry(from).or_default().insert(call);
                    if forward {
                        exit.insert((from, call), call);
                    } else {
                        enter.insert((call, from), call);
                    }
                }
            } else {
                self.unresolved.insert(call);
                for arg in args {
                    self.link(arg, call);
                }
            }
        }
        let start = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.path == path && s.range.start <= caret && caret <= s.range.end)
            .min_by_key(|(_, s)| {
                (s.range.end.line - s.range.start.line, s.range.end.col.saturating_sub(s.range.start.col))
            })
            .map(|(i, _)| i)
            .ok_or_else(|| IdeError::invalid("Place the caret on a Java local, argument, return or call"))?;
        if !forward {
            let mut reversed = BTreeMap::<Id, BTreeSet<Id>>::new();
            for (from, tos) in self.edges {
                for to in tos {
                    reversed.entry(to).or_default().insert(from);
                }
            }
            self.edges = reversed;
        }
        let mut report = Report::default();
        let mut steps = vec![];
        let mut active = BTreeSet::new();
        let mut stack = vec![(start, false, None::<Rc<Frame>>)];
        while let Some((id, leaving, context)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            if leaving {
                active.remove(&id);
                continue;
            }
            if steps.len() >= 5000 {
                report.truncated = true;
                break;
            }
            let mut step = self.nodes[id].clone();
            step.depth = active.len();
            if !active.insert(id) {
                step.label.push_str("  ↩ Cycle");
            } else {
                if self.unresolved.contains(&id) {
                    step.label.push_str("  ·  Unresolved dispatch or source");
                    report.unresolved += 1;
                }
                stack.push((id, true, None));
                if let Some(next) = self.edges.get(&id) {
                    for &n in next.iter().rev() {
                        let frame = if let Some(&call) = enter.get(&(id, n)) {
                            Some(Rc::new(Frame(call, context.clone())))
                        } else if let (Some(&call), Some(active)) = (exit.get(&(id, n)), context.as_ref()) {
                            if active.0 != call {
                                continue;
                            }
                            active.1.clone()
                        } else {
                            context.clone()
                        };
                        stack.push((n, false, frame));
                    }
                }
            }
            steps.push(step);
        }
        report.groups.push(Group { title: if forward { "Consumers" } else { "Sources" }.into(), steps });
        Ok(report)
    }
}
