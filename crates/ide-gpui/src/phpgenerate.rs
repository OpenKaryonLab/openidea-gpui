//! Generate (Alt+Insert) in a PHP class or trait: Constructor, Getters, Setters and Implement Methods. The code is
//! read and written by `ide_language`.

use crate::actions::{Out, Sel};
use crate::editor::DocView;
use crate::prompt::Level;
use gpui_kit::*;
use ide_language::{PhpClass, PhpGenerator};

const LABELS: [(&str, PhpGenerator); 5] = [
    ("Constructor\u{2026}", PhpGenerator::Constructor),
    ("Getters\u{2026}", PhpGenerator::Getters),
    ("Setters\u{2026}", PhpGenerator::Setters),
    ("Getters and Setters\u{2026}", PhpGenerator::GettersAndSetters),
    ("Implement Methods\u{2026}", PhpGenerator::MagicMethods),
];
const KIND: &str = "source.generate.php";

fn wanted(class: &PhpClass, what: PhpGenerator) -> bool {
    match what {
        // A class without properties gets an empty constructor.
        PhpGenerator::Constructor => class.wants_constructor(),
        _ => !class.candidates(what).is_empty(),
    }
}

/// The Generate rows for the class in `class`; those with nothing to write are left out.
pub fn entries(class: &PhpClass) -> Vec<lsp_types::CodeAction> {
    LABELS
        .iter()
        .filter(|(_, what)| wanted(class, *what))
        .map(|(label, _)| lsp_types::CodeAction {
            title: crate::locale::text(label).to_string(),
            kind: Some(KIND.into()),
            ..Default::default()
        })
        .collect()
}

pub fn entry(action: &lsp_types::CodeAction) -> Option<PhpGenerator> {
    (action.kind.as_ref()?.as_str() == KIND)
        .then(|| LABELS.iter().find(|(label, _)| crate::locale::text(label) == action.title).map(|(_, what)| *what))?
}

fn title(what: PhpGenerator) -> &'static str {
    match what {
        PhpGenerator::Constructor => "Choose Properties to Initialize by Constructor",
        PhpGenerator::Getters => "Choose Properties to Generate Getters For",
        PhpGenerator::Setters => "Choose Properties to Generate Setters For",
        PhpGenerator::GettersAndSetters => "Choose Properties to Generate Getters and Setters For",
        PhpGenerator::MagicMethods => "Select Methods to Implement",
    }
}

pub fn run(view: &mut DocView, what: PhpGenerator, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return view.say(Level::Info, "Cannot modify a read-only file".into(), cx);
    }
    let (text, at) = {
        let s = view.state.read(cx);
        (s.text().to_string(), s.cursor())
    };
    let host = view.backend.host.clone();
    let Some(class) = host.syntax().php_class(&text, at) else { return };
    let rows = class.candidates(what);
    let write = move |view: &mut DocView, chosen: Vec<usize>, window: &mut Window, cx: &mut Context<DocView>| {
        // An edit closes the chooser, so the text is still the one it was opened on.
        let Some((range, new)) = host.syntax().php_generate(&text, at, what, &chosen, &view.indent.unit()) else {
            return;
        };
        let caret = range.start + new.trim_end().len();
        view.state.update(cx, |s, cx| {
            crate::actions::apply(s, Out { edits: vec![(range, new)], sels: vec![Sel::caret(caret)] }, window, cx);
        });
    };
    if rows.is_empty() {
        return write(view, Vec::new(), window, cx);
    }
    let constructor = what == PhpGenerator::Constructor;
    let checked = what != PhpGenerator::MagicMethods;
    let title = crate::locale::text(title(what));
    crate::fieldchooser::open(view, title.to_string().into(), rows, (checked, !constructor), write, window, cx);
}
