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
}

impl Graph {
    fn node(&mut self, unit: &Unit<'_>, n: Node<'_>) -> Id {
        let label = text(n, unit.source).split_whitespace().collect::<Vec<_>>().join(" ");
        self.nodes.push(unit.step(n, label.chars().take(140).collect()));
        self.nodes.len() - 1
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
            let mut data = Method { parameters: vec![], returns: vec![] };
            let mut defs = Definitions::new();
            // Reaching definitions on each side of an if are independent. Join
            // them only after the alternative, so a later read sees either source.
            let mut branches = BTreeMap::<usize, (Definitions, Option<Definitions>)>::new();
            for p in children(params) {
                if let Some(id) = p.child_by_field_name("name") {
                    let vertex = self.node(unit, id);
                    data.parameters.push(vertex);
                    defs.insert(id.start_byte(), BTreeSet::from([vertex]));
                }
            }
            let Some(body) = method.child_by_field_name("body") else { continue };
            let mut stack = vec![(body, false)];
            let mut values = BTreeMap::new();
            while let Some((n, exit)) = stack.pop() {
                if cancel.is_cancelled() {
                    return;
                }
                if METHODS.contains(&n.kind()) || TYPES.contains(&n.kind()) || n.kind() == "lambda_expression" {
                    continue;
                }
                if !exit {
                    if let Some(p) = n.parent().filter(|p| p.kind() == "if_statement") {
                        if p.child_by_field_name("consequence") == Some(n) {
                            branches.insert(p.id(), (defs.clone(), None));
                        } else if p.child_by_field_name("alternative") == Some(n)
                            && let Some((before, yes)) = branches.get_mut(&p.id())
                        {
                            *yes = Some(std::mem::replace(&mut defs, before.clone()));
                        }
                    }
                    stack.push((n, true));
                    stack.extend(children(n).into_iter().rev().map(|c| (c, false)));
                    continue;
                }
                if n.kind() == "if_statement" {
                    if let Some((before, yes)) = branches.remove(&n.id()) {
                        for (id, sources) in yes.unwrap_or(before) {
                            defs.entry(id).or_default().extend(sources);
                        }
                    }
                    continue;
                }
                let value = |n: Node<'_>| values.get(&n.id()).copied();
                let field = |name: &str| n.child_by_field_name(name).and_then(value);
                let id = match n.kind() {
                    "identifier" => {
                        let Some(decl) = bindings.lookup(text(n, src), n.start_byte()) else { continue };
                        let is_label = n.parent().is_some_and(|p| {
                            matches!(p.kind(), "method_invocation" | "field_access")
                                && p.child_by_field_name("object") != Some(n)
                        });
                        if is_label {
                            continue;
                        }
                        let v = self.node(unit, n);
                        if decl.at == n.start_byte() {
                            defs.insert(decl.at, BTreeSet::from([v]));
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
                    "variable_declarator" => {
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
                            defs.insert(d.at, BTreeSet::from([to]));
                        }
                        to
                    }
                    "return_statement" => {
                        let Some(from) = n.named_child(0).and_then(value) else { continue };
                        let v = self.node(unit, n);
                        self.link(from, v);
                        data.returns.push(v);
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
                            self.calls.push(((target, text(name, src).into(), args.len()), v, args));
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
                            defs.insert(d.at, BTreeSet::from([v]));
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
