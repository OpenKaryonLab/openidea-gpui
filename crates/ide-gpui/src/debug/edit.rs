//! Set Value keeps the frame and the adapter's original names, including relabelled map entries.
use super::*;

#[derive(Debug, PartialEq, Eq, Clone)]
pub(super) struct Edit {
    id: DebugSessionId,
    epoch: u64,
    frame: i64,
    path: Vec<usize>,
    container: i64,
    name: String,
    evaluate: Option<String>,
    initial: String,
}

impl Edit {
    fn at(s: &Session, path: &[usize]) -> Option<Self> {
        if s.running || s.exit.is_some() || s.edit_pending || path.len() < 2 {
            return None;
        }
        let (last, parents) = path.split_last()?;
        let mut parent = s.scopes.get(parents[0])?;
        for &i in &parents[1..] {
            parent = parent.children.as_ref()?.get(i)?;
        }
        let node = parent.children.as_ref()?.get(*last)?;
        if parent.reference <= 0 || node.read_only || node.adapter_name().is_empty() {
            return None;
        }
        Some(Self {
            id: s.id,
            epoch: s.epoch,
            frame: s.frame()?.id,
            path: path.to_vec(),
            container: parent.reference,
            name: node.adapter_name().into(),
            evaluate: node.evaluate_name.clone(),
            initial: node.value.clone(),
        })
    }

    fn apply(&self, session: &mut Session, value: Variable) -> bool {
        if Self::at(session, &self.path).as_ref() != Some(self) {
            return false;
        }
        let Some(node) = node_at(&mut session.scopes, &self.path) else { return false };
        node.value = value.value;
        if let Some(t) = value.type_name {
            node.type_name = Some(t);
        }
        node.memory = value.memory_reference;
        node.reference = value.variables_reference;
        node.children = None;
        node.open = false;
        true
    }
}

impl Debugger {
    pub(super) fn variable_edit(&self, path: &[usize]) -> Option<Edit> {
        Edit::at(self.current()?, path)
    }

    pub(super) fn edit_variable(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        use crate::prompt::{Choice, Prompt};
        let Some(edit) = self.variable_edit(&path).filter(|_| self.caps().set_value) else { return };
        let Some(ws) = self.workspace.clone() else { return };
        let (Some(handle), Ok(overlay)) = (Workspace::window_of(&ws, cx), ws.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return;
        };
        let debugger = cx.weak_entity();
        let prompt = Prompt {
            title: "Set Value".into(),
            body: crate::locale::message("New value for {name}", "name", &edit.name),
            input: Some(edit.initial.clone()),
            choices: vec![
                Choice::new("Set Value", move |text, _, cx| {
                    if let Some(text) = text {
                        debugger.update(cx, |d, cx| d.set_value(edit, text, cx)).ok();
                    }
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

    fn set_value(&mut self, edit: Edit, value: String, cx: &mut Context<Self>) {
        if !self.caps().set_value || self.variable_edit(&edit.path).as_ref() != Some(&edit) {
            return;
        }
        self.session_mut(edit.id).edit_pending = true;
        let watches = self.saved.watches.clone();
        let context = self.eval_context(edit.id);
        let request = edit.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            let result = ops::debug::debug_set_variable(
                &host,
                request.id,
                request.container,
                request.name,
                request.evaluate,
                Some(request.frame),
                value,
            )
            .await?;
            let mut refreshed = Vec::new();
            for expr in &watches {
                let v = ops::debug::debug_evaluate_in(
                    &host,
                    request.id,
                    Some(request.frame),
                    expr.clone(),
                    context.clone(),
                )
                .await;
                refreshed.push(match v {
                    Ok(v) => Node { name: expr.clone(), ..Node::from(v) },
                    Err(e) => Node::text(expr, e.message),
                });
            }
            Ok((result, watches, refreshed))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |d, cx| {
                let Some(s) = d.sessions.iter_mut().find(|s| s.id == edit.id && s.epoch == edit.epoch) else { return };
                s.edit_pending = false;
                if d.active != Some(edit.id) || Edit::at(s, &edit.path).as_ref() != Some(&edit) {
                    return;
                }
                match result {
                    Ok((value, watches, refreshed)) => {
                        edit.apply(s, value);
                        if d.saved.watches == watches {
                            s.watches = refreshed;
                        }
                        d.evaluate_inline(true, cx);
                    }
                    Err(e) => d.fail(format!("Cannot set {}. {}", edit.name, e.message), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn assignments_target_the_adapter_name_and_only_the_original_stop() {
        let mut session = Session::new(DebugSessionId(4));
        session.running = false;
        session.frames.push(StackFrame {
            id: 77,
            name: "main".into(),
            path: None,
            line: 0,
            column: 0,
            presentation_hint: None,
            instruction_pointer_reference: None,
            adapter_source: false,
            missing_source: None,
        });
        let mut local = Node::text("value", "1".into());
        local.variable = Some("1".into());
        local.read_only = false;
        let mut scope = Node::text("Locals", String::new());
        scope.reference = 45;
        scope.children = Some(vec![local, Node::text("constant", "2".into())]);
        session.scopes.push(scope);
        assert!(Edit::at(&session, &[0]).is_none());
        assert!(Edit::at(&session, &[0, 1]).is_none());
        let edit = Edit::at(&session, &[0, 0]).unwrap();
        assert_eq!((edit.container, edit.name.as_str(), edit.frame), (45, "1", 77));
        let value = Variable {
            name: "1".into(),
            value: "42".into(),
            type_name: None,
            variables_reference: 0,
            evaluate_name: None,
            read_only: false,
            lazy: false,
            memory_reference: None,
        };
        session.epoch += 1;
        assert!(!edit.apply(&mut session, value.clone()));
        assert_eq!(node_at(&mut session.scopes, &[0, 0]).unwrap().value, "1");
        let edit = Edit::at(&session, &[0, 0]).unwrap();
        assert!(edit.apply(&mut session, value));
        let updated = node_at(&mut session.scopes, &[0, 0]).unwrap();
        assert_eq!((updated.name.as_str(), updated.value.as_str()), ("value", "42"));
    }
}
