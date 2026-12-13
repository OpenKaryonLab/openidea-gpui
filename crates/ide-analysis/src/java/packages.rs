//! Strongly connected components over resolved in-scope types. Imports provide
//! names for resolution, but an unused import is not a package dependency.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Packages {
    types: BTreeMap<String, Option<String>>,
    /// Methods, fields and enum constants declared by each type, for static imports.
    members: BTreeMap<String, BTreeSet<String>>,
    files: Vec<File>,
}

struct Use {
    name: String,
    site: Step,
    /// Enclosing types, innermost first: their member types are in scope.
    scopes: Vec<String>,
}

struct File {
    imports: Imports,
    uses: Vec<Use>,
    /// Unqualified calls and unbound names, which a static import may provide.
    names: BTreeMap<String, Step>,
    /// Members the file declares itself.
    own: BTreeSet<String>,
}

fn members<'a>(declaration: Node<'_>, src: &'a str) -> Vec<&'a str> {
    let Some(body) = declaration.child_by_field_name("body") else { return vec![] };
    let mut names = vec![];
    for member in children(body)
        .into_iter()
        .flat_map(|c| if c.kind() == "enum_body_declarations" { children(c) } else { vec![c] })
    {
        match member.kind() {
            "method_declaration" | "enum_constant" => names.extend(member.child_by_field_name("name")),
            "field_declaration" | "constant_declaration" => names.extend(
                children(member)
                    .into_iter()
                    .filter(|d| d.kind() == "variable_declarator")
                    .filter_map(|d| d.child_by_field_name("name")),
            ),
            _ => {}
        }
    }
    names.into_iter().map(|n| text(n, src)).collect()
}

/// A type variable of an enclosing class or method is not a dependency.
fn type_parameter(mut n: Node<'_>, name: &str, src: &str) -> bool {
    while let Some(p) = n.parent() {
        if let Some(params) = p.child_by_field_name("type_parameters")
            && children(params).into_iter().any(|t| {
                children(t)
                    .into_iter()
                    .find(|id| id.kind() == "type_identifier")
                    .is_some_and(|id| text(id, src) == name)
            })
        {
            return true;
        }
        n = p;
    }
    false
}

impl Packages {
    pub(super) fn visit(&mut self, unit: &Unit<'_>, root: Node<'_>, cancel: &CancellationToken) {
        let src = unit.source;
        let mut file =
            File { imports: Imports::new(root, src), uses: vec![], names: BTreeMap::new(), own: BTreeSet::new() };
        let bindings = Bindings::collect(root, src, cancel);
        for n in descendants(root, cancel) {
            if TYPES.contains(&n.kind())
                && let Some(id) = unit.qualified_type(n)
            {
                let declared = members(n, src);
                file.own.extend(declared.iter().map(|m| m.to_string()));
                self.members.entry(id.clone()).or_default().extend(declared.into_iter().map(str::to_owned));
                // Two source roots can contain competing definitions of one class.
                self.types
                    .entry(id)
                    .and_modify(|old| *old = None)
                    .or_insert_with(|| Some(unit.imports.package.clone()));
            }
            let name = text(n, src);
            let first = name.split('.').next().unwrap_or("");
            let up = n.parent();
            let container = up.map(|n| n.kind());
            let field = |f: &str| up.and_then(|p| p.child_by_field_name(f)) == Some(n);
            let unbound = bindings.lookup(first, n.start_byte()).is_none();
            let type_like = unbound && name.rsplit('.').next().is_some_and(|s| s.starts_with(char::is_uppercase));
            match n.kind() {
                "type_identifier" | "scoped_type_identifier"
                    if container != Some("scoped_type_identifier") && !type_parameter(n, first, src) => {}
                "identifier" | "field_access"
                    if matches!(container, Some("method_invocation" | "field_access"))
                        && field("object")
                        && type_like => {}
                "identifier" | "field_access"
                    if container == Some("method_reference") && n.prev_named_sibling().is_none() && type_like => {}
                "identifier" | "scoped_identifier"
                    if matches!(container, Some("marker_annotation" | "annotation")) && field("name") => {}
                "identifier" => {
                    let call = container == Some("method_invocation")
                        && field("name")
                        && up.is_some_and(|p| p.child_by_field_name("object").is_none());
                    let read = unbound
                        && (container.is_some_and(|c| VALUES.contains(&c))
                            || matches!(container, Some("method_invocation" | "field_access")) && field("object"));
                    if call || read {
                        file.names.entry(name.to_owned()).or_insert_with(|| unit.step(n, name.into()));
                    }
                    continue;
                }
                _ => continue,
            }
            let mut scopes = vec![];
            let mut owner = parent(n, TYPES);
            while let Some(declaration) = owner {
                scopes.extend(unit.qualified_type(declaration));
                owner = parent(declaration, TYPES);
            }
            file.uses.push(Use { name: name.to_owned(), site: unit.step(n, name.into()), scopes });
        }
        self.files.push(file);
    }

    pub(super) fn report(self, cancel: &CancellationToken) -> IdeResult<Report> {
        let mut edges = BTreeMap::<(String, String), Step>::new();
        let mut unknown = BTreeMap::new();
        for file in self.files {
            let imports = &file.imports;
            let from = &imports.package;
            let mut record = |label: String, direct: String, target: Option<&String>, mut site: Step| {
                if let Some(to) = target {
                    if from != to {
                        site.label = format!("{from} → {to}  ·  {label}");
                        edges.entry((from.clone(), to.clone())).or_insert(site);
                    }
                } else {
                    site.label = format!("External or unresolved  ·  {direct}");
                    unknown.entry(direct).or_insert(site);
                }
            };
            for Use { name, site, scopes } in file.uses {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let first = name.split('.').next().unwrap_or("");
                let explicit = imports.exact.get(first);
                let member = scopes.iter().map(|s| format!("{s}.{name}")).find(|q| self.types.contains_key(q));
                let direct = if let Some(member) = member {
                    member
                } else if let Some(import) = explicit {
                    format!("{import}{}", &name[first.len()..])
                } else if self.types.contains_key(&name) || imports.package.is_empty() {
                    name.clone()
                } else {
                    format!("{}.{}", imports.package, name)
                };
                let target = self
                    .types
                    .get(&direct)
                    .or_else(|| {
                        if explicit.is_some() {
                            return None;
                        }
                        let mut candidates =
                            imports.stars.iter().filter_map(|s| self.types.get(&format!("{s}.{name}")));
                        let first = candidates.next()?;
                        candidates.next().is_none().then_some(first)
                    })
                    .and_then(Option::as_ref);
                record(name, direct, target, site);
            }
            // A static import is a dependency once one of its names is used. A wildcard from
            // a type outside the scope may provide any name the file does not declare.
            for (ty, member) in &imports.statics {
                let used = match (member, self.members.get(ty)) {
                    (Some(m), _) => file.names.get_key_value(m),
                    (None, Some(members)) => file.names.iter().find(|(n, _)| members.contains(*n)),
                    (None, None) => file.names.iter().find(|(n, _)| !file.own.contains(*n)),
                };
                if let Some((used, site)) = used {
                    record(
                        format!("{ty}.{used}"),
                        ty.clone(),
                        self.types.get(ty).and_then(Option::as_ref),
                        site.clone(),
                    );
                }
            }
        }
        let mut report = Report { unresolved: unknown.len(), ..Default::default() };
        let mut outgoing = BTreeMap::<&str, Vec<&str>>::new();
        let mut incoming = BTreeMap::<&str, Vec<&str>>::new();
        for (a, b) in edges.keys() {
            outgoing.entry(a).or_default().push(b);
            incoming.entry(b).or_default().push(a);
        }
        // Kosaraju, iterative even for long dependency chains.
        let mut seen = BTreeSet::new();
        let mut order = Vec::new();
        for &start in outgoing.keys() {
            let mut stack = vec![(start, false)];
            while let Some((name, leaving)) = stack.pop() {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                if leaving {
                    order.push(name);
                    continue;
                }
                if seen.insert(name) {
                    stack.push((name, true));
                    stack.extend(outgoing.get(name).into_iter().flatten().map(|&n| (n, false)));
                }
            }
        }
        seen.clear();
        for start in order.into_iter().rev() {
            if seen.contains(start) {
                continue;
            }
            let mut group = BTreeSet::new();
            let mut stack = vec![start];
            while let Some(name) = stack.pop() {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                if seen.insert(name) {
                    group.insert(name);
                    stack.extend(incoming.get(name).into_iter().flatten().copied());
                }
            }
            if group.len() > 1 {
                let mut steps = vec![];
                for &from in &group {
                    for &to in outgoing.get(from).into_iter().flatten().filter(|n| group.contains(**n)) {
                        steps.push(edges[&(from.to_owned(), to.to_owned())].clone());
                    }
                }
                report.groups.push(Group {
                    title: format!("Package cycle · {}", group.into_iter().collect::<Vec<_>>().join(", ")),
                    steps,
                });
            }
        }
        if !unknown.is_empty() {
            report.groups.push(Group {
                title: "External or unresolved references".into(),
                steps: unknown.into_values().collect(),
            });
        }
        Ok(report)
    }
}
