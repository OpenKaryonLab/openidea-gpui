//! Refactor › Move (F6) in a Java file. jdtls offers it as a code action whose command the editor runs itself
//! (`java.action.applyRefactoringCommand`): a pick list asks for the package, class, field or parameter, then the
//! server checks the move and computes the edit.

use crate::chooser::{Item, Picked};
use crate::editor::DocView;
use crate::javadlg::{Next, next};
use crate::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_host::ops::lsp;
use ide_lsp::types::{Command, ServerRefactored};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const COMMAND: &str = "java.action.applyRefactoringCommand";

/// The refactoring jdtls leaves to the editor: its name, the code action's parameters and what is refactored.
pub fn left_to_the_editor(command: Option<&Command>) -> Option<Vec<Value>> {
    command.filter(|c| c.command == COMMAND).map(|c| c.arguments.clone())
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// The packages a file can move to, without the one it is in.
pub fn package_rows(packages: Vec<Value>) -> Vec<(Item, Value)> {
    let row = |p: Value| {
        let name = text(&p, "displayName");
        let label = if name.is_empty() { crate::locale::text("(default package)").to_string() } else { name };
        (Item::new(label).detail(text(&p, "path")).icon("package"), p)
    };
    packages.into_iter().filter(|p| p["isParentOfSelectedFile"] != true).map(row).collect()
}

/// The fields and parameters an instance method can move to.
pub fn receiver_rows(targets: Vec<Value>) -> Vec<(Item, Value)> {
    let row = |t: Value| {
        let kind = if t["isField"] == true { "Field" } else { "Parameter" };
        let label = format!("{} {}", text(&t, "type"), text(&t, "name"));
        (Item::new(label).detail(crate::locale::text(kind).to_string()), t)
    };
    targets.into_iter().map(row).collect()
}

/// The classes `moved` can go into, by name: not the class it is in, nor itself when it is a class.
pub fn class_rows(types: Vec<Value>, moved: &Value, is_type: bool) -> Vec<(Item, Value)> {
    let own = text(moved, "enclosingTypeName");
    let mut without = HashSet::new();
    if !own.is_empty() {
        if is_type {
            without.insert(format!("{own}.{}", text(moved, "displayName")));
        }
        without.insert(own);
    }
    let mut rows: Vec<(Item, Value)> = types
        .into_iter()
        .filter_map(|t| {
            let (name, inside) = (text(&t, "name"), text(&t, "containerName"));
            let full = if inside.is_empty() { name.clone() } else { format!("{inside}.{name}") };
            (!name.is_empty() && !without.contains(&full))
                .then(|| (Item::new(name).detail(inside).icon("symbol-class"), t))
        })
        .collect();
    rows.sort_by(|(a, _), (b, _)| (&a.label, &a.detail).cmp(&(&b.label, &b.detail)));
    rows
}

/// What `java/move` is asked for: its kind and arguments, the destination still missing.
#[derive(Clone)]
pub struct Move {
    kind: &'static str,
    request: Value,
}

impl Move {
    pub fn new(kind: &'static str, params: &Value) -> Self {
        let source: Vec<_> = params["textDocument"]["uri"].as_str().into_iter().collect();
        Self { kind, request: json!({ "sourceUris": source, "params": params }) }
    }

    fn to(mut self, destination: Value) -> Self {
        self.request["destination"] = destination;
        self
    }
}

impl DocView {
    /// Runs the refactoring of a `java.action.applyRefactoringCommand`.
    pub(crate) fn start_java_refactoring(&mut self, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let (params, moved) = (arg(1), arg(2));
        let name = text(&moved, "displayName");
        let to_class = crate::locale::message("Move {name} to Class", "name", &name);
        match arg(0).as_str().unwrap_or_default() {
            "changeSignature" => self.start_signature(window, cx),
            "moveFile" => {
                let uri = text(&moved, "uri");
                let path = ide_lsp::uri_to_path(&uri).unwrap_or_else(|| self.path.clone());
                let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let title = crate::locale::message("Move {name} to Package", "name", &file);
                let what = Move { kind: "moveResource", request: json!({ "sourceUris": [uri], "params": null }) };
                self.java_destinations(what, title, "No packages to move the file to", package_rows, window, cx)
            }
            "moveInstanceMethod" => {
                let title = crate::locale::message("Move Instance Method {name}", "name", &name);
                let none = "No fields or parameters to move the method to";
                let what = Move::new("moveInstanceMethod", &params);
                self.java_destinations(what, title, none, receiver_rows, window, cx)
            }
            "moveStaticMember" => {
                // The JDT kinds of a class, an enum and an annotation type.
                let is_type = matches!(moved["memberType"].as_u64(), Some(55 | 71 | 81));
                self.java_classes(Move::new("moveStaticMember", &params), to_class, moved, is_type, window, cx)
            }
            "moveType" => {
                let can = |kind: &str| {
                    moved["supportedDestinationKinds"].as_array().is_some_and(|k| k.iter().any(|k| k == kind))
                };
                let (file, class) = (Move::new("moveTypeToNewFile", &params), Move::new("moveTypeToClass", &params));
                match (can("newFile"), can("class")) {
                    (true, true) => {
                        let rows = vec![
                            Item::new(crate::locale::message("Move {name} to a new file", "name", &name)),
                            Item::new(crate::locale::message("Move {name} to another class", "name", &name)),
                        ];
                        let run = move |this: &mut Self, i: usize, window: &mut Window, cx: &mut Context<Self>| match i
                        {
                            0 => this.java_move(file.clone(), None, window, cx),
                            _ => this.java_classes(class.clone(), to_class.clone(), moved.clone(), true, window, cx),
                        };
                        self.pick_java("Move".into(), rows, run, window, cx)
                    }
                    (true, false) => self.java_move(file, None, window, cx),
                    (false, true) => self.java_classes(class, to_class, moved, true, window, cx),
                    (false, false) => self.say(Level::Info, "Nothing to move here".into(), cx),
                }
            }
            other => self.say(Level::Warning, format!("Unknown refactoring '{other}'"), cx),
        }
    }

    fn java_destinations(
        &mut self,
        what: Move,
        title: String,
        none: &'static str,
        rows: fn(Vec<Value>) -> Vec<(Item, Value)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (kind, args) = (what.kind.to_owned(), what.request.to_string());
        self.ask(
            move |host, w, id, doc, _| async move {
                let found = lsp::lsp_java_move_destinations(&host, &w, id, doc, kind, args).await?;
                Ok(found.iter().filter_map(|json| serde_json::from_str(json).ok()).collect())
            },
            move |this, found: Vec<Value>, window, cx| {
                this.pick_destination(what, title, none, rows(found), window, cx)
            },
            window,
            cx,
        );
    }

    fn java_classes(
        &mut self,
        what: Move,
        title: String,
        moved: Value,
        is_type: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = Some(text(&moved, "projectName")).filter(|p| !p.is_empty());
        self.ask(
            move |host, w, id, doc, _| async move {
                let found = lsp::lsp_java_source_types(&host, &w, id, doc, project).await?;
                Ok(found.iter().filter_map(|json| serde_json::from_str(json).ok()).collect())
            },
            move |this, found: Vec<Value>, window, cx| {
                let rows = class_rows(found, &moved, is_type);
                this.pick_destination(what, title, "No classes to move to", rows, window, cx)
            },
            window,
            cx,
        );
    }

    fn pick_destination(
        &mut self,
        what: Move,
        title: String,
        none: &'static str,
        rows: Vec<(Item, Value)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if rows.is_empty() {
            return self.say(Level::Info, none.into(), cx);
        }
        let (items, targets): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        let run = move |this: &mut Self, i: usize, window: &mut Window, cx: &mut Context<Self>| {
            this.java_move(what.clone().to(targets[i].clone()), None, window, cx)
        };
        self.pick_java(title, items, run, window, cx);
    }

    fn pick_java(
        &mut self,
        title: String,
        items: Vec<Item>,
        run: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = crate::workspace::Workspace::of_window(window, cx) else { return };
        let view = cx.weak_entity();
        // The workspace may be the one that is calling: the list opens once it is free.
        window.defer(cx, move |window, cx| {
            let chooser = ws.read(cx).chooser().clone();
            chooser.update(cx, |c, cx| {
                let pick = move |picked, window: &mut Window, cx: &mut App| {
                    let Picked::Item(i) = picked else { return };
                    view.update(cx, |this, cx| run(this, i, window, cx)).ok();
                };
                c.show(title, "Destination", items, false, pick, window, cx)
            });
        });
    }

    /// Asks the server for the move, `token` accepting the problems it found before, and applies its edit.
    fn java_move(&mut self, what: Move, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (kind, args) = (what.kind.to_owned(), what.request.to_string());
        self.ask(
            move |host, w, id, doc, _| async move { lsp::lsp_java_move(&host, &w, id, doc, kind, args, token).await },
            move |this, answer, window, cx| this.java_move_answer(what, answer, window, cx),
            window,
            cx,
        );
    }

    /// Applies the edit of a move, asks about the problems the server found or says why nothing moves.
    pub fn java_move_answer(
        &mut self,
        what: Move,
        answer: ServerRefactored,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match next(answer) {
            Next::Fail(why) => self.say(Level::Info, crate::locale::message("Cannot move: {why}", "why", &why), cx),
            Next::Apply(edit) => self.ask(
                move |host, w, _, _, _| async move { lsp::apply_workspace_edit(&host, &w, edit).await },
                |_, (), _, _| {},
                window,
                cx,
            ),
            Next::Confirm(found, token) => {
                let view = cx.entity();
                let go = Choice::new("Continue", move |_, window, cx| {
                    view.update(cx, |this, cx| this.java_move(what, Some(token), window, cx))
                });
                let prompt = Prompt {
                    title: "Problems Detected".into(),
                    body: found.join("\n"),
                    input: None,
                    choices: vec![go.primary(), Choice::cancel()],
                };
                self.ask_prompt(prompt, window, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn labels(rows: &[(Item, Value)]) -> Vec<(&str, &str)> {
        rows.iter().map(|(i, _)| (i.label.as_str(), i.detail.as_str())).collect()
    }

    #[test]
    fn a_file_moves_to_any_package_but_its_own() {
        let rows = package_rows(vec![
            json!({ "displayName": "", "path": "/p/src", "isParentOfSelectedFile": false }),
            json!({ "displayName": "shop", "path": "/p/src/shop", "isParentOfSelectedFile": true }),
            json!({ "displayName": "shop.util", "path": "/p/src/shop/util", "isParentOfSelectedFile": false }),
        ]);
        assert_eq!(labels(&rows), [("(default package)", "/p/src"), ("shop.util", "/p/src/shop/util")]);
        assert_eq!(rows[1].1["displayName"], "shop.util", "the server gets its own package back");
    }

    #[test]
    fn a_member_moves_to_the_other_classes_by_name() {
        let types = || {
            vec![
                json!({ "name": "Order", "containerName": "shop" }),
                json!({ "name": "Line", "containerName": "shop.Order" }),
                json!({ "name": "App", "containerName": "shop" }),
            ]
        };
        let moved = json!({ "displayName": "Line", "enclosingTypeName": "shop.Order" });
        assert_eq!(labels(&class_rows(types(), &moved, true)), [("App", "shop")]);
        assert_eq!(labels(&class_rows(types(), &moved, false)), [("App", "shop"), ("Line", "shop.Order")]);
    }

    #[test]
    fn a_method_moves_to_its_fields_and_parameters() {
        let rows = receiver_rows(vec![
            json!({ "type": "Order", "name": "order", "isField": false }),
            json!({ "type": "Shop", "name": "shop", "isField": true }),
        ]);
        assert_eq!(labels(&rows), [("Order order", "Parameter"), ("Shop shop", "Field")]);
    }
}
