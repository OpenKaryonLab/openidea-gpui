//! Strongly connected components over resolved in-scope types. Imports provide
//! names for resolution, but an unused import is not a package dependency.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Packages {
    types: BTreeMap<String, Option<String>>,
    files: Vec<(Imports, Vec<(String, Step)>)>,
}

impl Packages {
    pub(super) fn visit(&mut self, unit: &Unit<'_>, root: Node<'_>, cancel: &CancellationToken) {
        let mut uses = Vec::new();
        let bindings = Bindings::collect(root, unit.source, cancel);
        for n in descendants(root, cancel) {
            if TYPES.contains(&n.kind())
                && let Some(id) = unit.qualified_type(n)
            {
                // Two source roots can contain competing definitions of one class.
                self.types
                    .entry(id)
                    .and_modify(|old| *old = None)
                    .or_insert_with(|| Some(unit.imports.package.clone()));
            }
            let name = text(n, unit.source);
            let container = n.parent().map(|n| n.kind());
            match n.kind() {
                "type_identifier" | "scoped_type_identifier" if container != Some("scoped_type_identifier") => {}
                "identifier" | "field_access"
                    if matches!(container, Some("method_invocation" | "field_access"))
                        && n.parent().and_then(|p| p.child_by_field_name("object")) == Some(n)
                        && name.rsplit('.').next().is_some_and(|s| s.starts_with(char::is_uppercase))
                        && bindings.lookup(name.split('.').next().unwrap_or(""), n.start_byte()).is_none() => {}
                _ => continue,
            }
            uses.push((name.to_owned(), unit.step(n, name.into())));
        }
        self.files.push((Imports::new(root, unit.source), uses));
    }

    pub(super) fn report(self, cancel: &CancellationToken) -> IdeResult<Report> {
        let mut edges = BTreeMap::<(String, String), Step>::new();
        let mut unknown = BTreeMap::new();
        for (imports, uses) in self.files {
            for (name, mut site) in uses {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let first = name.split('.').next().unwrap_or("");
                let explicit = imports.exact.get(first);
                let direct = if let Some(import) = explicit {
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
                let from = &imports.package;
                if let Some(to) = target {
                    if from != to {
                        site.label = format!("{from} → {to}  ·  {name}");
                        edges.entry((from.clone(), to.clone())).or_insert(site);
                    }
                } else {
                    site.label = format!("External or unresolved  ·  {direct}");
                    unknown.entry(direct).or_insert(site);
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
