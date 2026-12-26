//! Pin to Top: fields shown first in every object of their type in Variables, kept per project.
use super::typesource::type_name;
use super::*;
use std::collections::BTreeSet;

/// Pinned fields by the name of the type that holds them.
pub type Pins = BTreeMap<String, BTreeSet<String>>;

/// The type a field is pinned to, the same for `Order`, `*Order` and `const Order &`. `None` for types unrelated
/// objects share: PHP's `object`, JavaScript's `Object`, Python's `dict`.
fn owner(node: &Node) -> Option<String> {
    const SHARED: [&str; 4] = ["object", "dict", "array", "stdclass"];
    let name = type_name(node.type_name.as_deref()?)?.full();
    (!SHARED.contains(&name.to_lowercase().as_str())).then_some(name)
}

/// A field with a name of its own: elements (`[0]`, `0`, `'key'`) and untyped group rows can't be pinned.
fn is_field(node: &Node) -> bool {
    node.type_name.as_ref().is_some_and(|t| !t.is_empty())
        && !node.name.is_empty()
        && !node.name.starts_with(['"', '\'', '['])
        && !node.name.chars().all(|c| c.is_ascii_digit())
}

/// The names pinned in `node`, when it has any.
pub(super) fn pinned<'a>(pins: &'a Pins, node: &Node) -> Option<&'a BTreeSet<String>> {
    if pins.is_empty() { None } else { pins.get(&owner(node)?) }
}

impl Debugger {
    pub(super) fn pins(&self) -> &Pins {
        &self.saved.pinned_fields
    }

    /// The type and name of the field at `path` of Variables, when it can be pinned.
    fn pin_key(&self, path: &[usize]) -> Option<(String, String)> {
        let scopes = &self.current()?.scopes;
        // Below a scope are the locals.
        let (_, parent) = path.split_last().filter(|(_, parent)| parent.len() > 1)?;
        let field = node_in(scopes, path).filter(|n| is_field(n))?;
        Some((owner(node_in(scopes, parent)?)?, field.name.clone()))
    }

    /// Whether the field at `path` is pinned; `None` when it can't be.
    pub(super) fn is_pinned(&self, path: &[usize]) -> Option<bool> {
        let (owner, name) = self.pin_key(path)?;
        Some(self.pins().get(&owner).is_some_and(|names| names.contains(&name)))
    }

    pub(super) fn toggle_pin(&mut self, path: &[usize], cx: &mut Context<Self>) {
        let Some((owner, name)) = self.pin_key(path) else { return };
        let names = self.saved.pinned_fields.entry(owner.clone()).or_default();
        if !names.remove(&name) {
            names.insert(name);
        }
        if names.is_empty() {
            self.saved.pinned_fields.remove(&owner);
        }
        self.persist();
        cx.notify();
    }

    /// Pin to Top on the selected row of Variables.
    pub fn toggle_selected_pin(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.selected_var.clone() {
            self.toggle_pin(&path, cx);
        }
    }
}
