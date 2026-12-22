//! Mark Object: a label the user gives one JVM object instance for the length of the session. It shows wherever that
//! instance appears: Variables, Watches, the evaluated expression, values at the line ends, hovers and Memory.
use super::*;

/// The identity in a JVM adapter's value: the simple type and the object's id (`Order@1234`, `String[2]@9 …`). `None`
/// for primitives, `null` and strings whose text only looks like one.
pub(super) fn jvm_object<'a>(value: &'a str, type_name: Option<&str>) -> Option<(&'a str, &'a str)> {
    const PRIMITIVES: &[&str] = &["boolean", "byte", "char", "short", "int", "long", "float", "double", "void"];
    let declared = type_name.unwrap_or_default().trim();
    let (head, rest) = value.split_once('@')?;
    let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let (id, after) = rest.split_at(digits);
    let named = head.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && head.chars().all(|c| c.is_alphanumeric() || "_$.[]".contains(c));
    if !named || id.is_empty() || !(after.is_empty() || after.starts_with(char::is_whitespace)) {
        return None;
    }
    let head = head.rsplit('.').next().unwrap_or(head);
    let text = declared.rsplit('.').next() == Some("String") && head != "String";
    (!PRIMITIVES.contains(&declared) && !text).then_some((head, id))
}

fn prefixed(mark: Option<&str>, value: String) -> String {
    match mark {
        Some(mark) => format!("[{mark}] {value}"),
        None => value,
    }
}

impl Session {
    fn object<'a>(&self, value: &'a str, type_name: Option<&str>) -> Option<(&'a str, &'a str)> {
        jvm_object(value, type_name).filter(|_| crate::javadebug::is_jvm_adapter(&self.adapter))
    }

    /// The label of the object `value` shows.
    pub(super) fn mark(&self, value: &str, type_name: Option<&str>) -> Option<&str> {
        self.marks.get(self.object(value, type_name)?.1).map(String::as_str)
    }

    /// The value of `n` behind its object's label.
    pub(super) fn labelled(&self, n: &Node) -> String {
        prefixed(self.mark(&n.value, n.type_name.as_deref()), n.value.clone())
    }
}

impl Debugger {
    /// The selected session stopped under a JVM adapter with `scopes`, for tests of what Mark Object shows.
    #[doc(hidden)]
    pub fn stand_in_jvm(&mut self, path: PathBuf, line: u32, scopes: Vec<Node>, cx: &mut Context<Self>) {
        self.stand_at(path, line, cx);
        let s = self.session_mut(DebugSessionId(u32::MAX));
        (s.adapter, s.scopes) = (crate::javadebug::JAVA_ADAPTER.into(), scopes);
        self.sync_values(cx);
    }

    fn menu_node(&self, menu: &DbgMenu) -> Option<&Node> {
        let s = self.current()?;
        match menu {
            DbgMenu::Variable(path) => node_in(&s.scopes, path),
            DbgMenu::Watch(i) => {
                let name = self.saved.watches.get(*i)?;
                s.watches.iter().find(|n| n.name == *name)
            }
            _ => None,
        }
    }

    /// The object a row shows while the program stands: `Order@1234`, its id and the label it has.
    fn markable(&self, menu: &DbgMenu) -> Option<(String, String, Option<String>)> {
        let s = self.current().filter(|s| !s.running)?;
        let node = self.menu_node(menu)?;
        let (head, id) = s.object(&node.value, node.type_name.as_deref())?;
        Some((format!("{head}@{id}"), id.to_owned(), s.marks.get(id).cloned()))
    }

    pub(super) fn mark_rows(&self, menu: &DbgMenu) -> Option<[Row; 2]> {
        let (_, _, mark) = self.markable(menu)?;
        let label = if mark.is_some() { "Unmark Object" } else { "Mark Object\u{2026}" };
        Some([Row::Sep, Row::item(MARK_OBJECT, label)])
    }

    /// Mark Object on the selected row of Variables or Watches.
    pub fn mark_selected(&mut self, cx: &mut Context<Self>) {
        let menu = match (&self.selected_var, self.selected_watch) {
            (Some(path), _) => DbgMenu::Variable(path.clone()),
            (None, Some(i)) => DbgMenu::Watch(i),
            _ => return,
        };
        self.mark_object(&menu, cx);
    }

    /// Asks for a label for the object of a row, or takes away the one it has.
    pub(super) fn mark_object(&mut self, menu: &DbgMenu, cx: &mut Context<Self>) {
        use crate::prompt::{Choice, Prompt};
        let (Some((shown, object, mark)), Some(id)) = (self.markable(menu), self.active) else { return };
        if mark.is_some() {
            return self.set_mark(id, object, "", cx);
        }
        let Some(ws) = self.workspace.clone() else { return };
        let (Some(handle), Ok(overlay)) = (Workspace::window_of(&ws, cx), ws.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return;
        };
        let debugger = cx.weak_entity();
        let prompt = Prompt {
            title: "Mark Object".into(),
            body: crate::locale::message("Label for {name}", "name", &shown),
            input: Some(String::new()),
            choices: vec![
                Choice::new("OK", move |text, _, cx| {
                    let text = text.unwrap_or_default();
                    debugger.update(cx, |d, cx| d.set_mark(id, object, &text, cx)).ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        cx.spawn(async move |_, cx| {
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
        })
        .detach();
    }

    /// An empty `label` removes the mark.
    fn set_mark(&mut self, id: DebugSessionId, object: String, label: &str, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else { return };
        match label.trim() {
            "" => s.marks.remove(&object),
            label => s.marks.insert(object, label.to_owned()),
        };
        self.sync_values(cx);
        cx.notify();
    }

    /// The rows of the Memory tab's instances with the labels of marked objects.
    pub(super) fn instance_rows(&self) -> Vec<(usize, String, String, bool, bool)> {
        let marks = self.current().map(|s| &s.marks);
        let mark = |id: Option<u64>| marks?.get(&id?.to_string()).map(String::as_str);
        let rows = self.heap.instance_rows().into_iter().zip(self.heap.instance_ids());
        rows.map(|((depth, name, value, more, open), id)| (depth, name, prefixed(mark(id), value), more, open))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::jvm_object;
    use core::prelude::v1::test;

    #[test]
    fn only_a_jvm_object_has_an_identity() {
        assert_eq!(jvm_object("Order@1234", Some("Order")), Some(("Order", "1234")));
        assert_eq!(jvm_object("java.util.HashMap@10 size=1", Some("Map")), Some(("HashMap", "10")));
        assert_eq!(jvm_object("String[0]@9", None), Some(("String[0]", "9")));
        assert_eq!(jvm_object("String@7 \"x\"", Some("java.lang.String")), Some(("String", "7")));
        for (value, kind) in [
            ("null", "Order"),
            ("42", "int"),
            ("\"Order@12\"", "String"),
            ("Order@12", "String"),
            ("a@1", "int"),
            ("me@12.example", "Order"),
            ("Order@", "Order"),
            ("@12", "Order"),
        ] {
            assert_eq!(jvm_object(value, Some(kind)), None, "{value}");
        }
    }
}
