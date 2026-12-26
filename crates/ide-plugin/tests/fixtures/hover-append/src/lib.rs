use openidea_plugin::hover::{Document, Hover, HoverProvider};
use openidea_plugin::hover_append::{HoverAppendProvider, HoverDocumentation};
use openidea_plugin::{Error, Invocation, Plugin, Position, register_plugin};

#[derive(Default)]
struct Fixture;

impl Plugin for Fixture {
    fn run_command(&mut self, id: &str, _: &Invocation, _: Option<&str>) -> Result<Option<String>, Error> {
        Err(Error::NotFound(id.into()))
    }
}

impl HoverProvider for Fixture {
    fn hover(&mut self, _: &Document, _: Position) -> Option<Hover> {
        Some(Hover::new("Immediate fixture content"))
    }
}

impl HoverAppendProvider for Fixture {
    fn append_hover(&mut self, doc: &HoverDocumentation) -> Option<String> {
        // "docs of widget" is what the window tests' server answers.
        let known = doc.value.contains("Creates a widget.") || doc.value.contains("docs of widget");
        (matches!(doc.language.as_str(), "java" | "fake") && doc.kind == "markdown" && known)
            .then(|| "Delayed documentation fixture".into())
    }
}

register_plugin!(Fixture, hover, hover_append);
