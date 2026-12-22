//! The editor's grammars, and syntax colours for a few lines of text outside the editor (previews, the
//! conflict dialog).

use crate::theme;
use gpui_kit::component::highlighter::{GrammarConfig, LanguageRegistry, SyntaxHighlighter};
use gpui_kit::component::input::Rope;
use gpui_kit::{App, HighlightStyle};
use std::ops::Range;

pub type LineStyles = Vec<(Range<usize>, HighlightStyle)>;

/// Registers the bundled grammars the kit does not ship, so that the editor colours their languages too.
pub fn register_grammars() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for g in ide_language::editor_grammars() {
            // The kit knows some grammars without a query that colours them (C#, Swift, CMake, Protobuf, GraphQL).
            if registry.language(g.name).is_none_or(|own| own.highlights.is_empty()) {
                registry.register(
                    g.name,
                    &GrammarConfig::new(g.name, g.language, Vec::new(), &g.highlights, g.injections, ""),
                );
            }
        }
    });
}

/// The grammar for languages without one of their own, by the `ui-mode` of their definition: the closest relative.
fn relative(ui_mode: &str) -> Option<&'static str> {
    Some(match ui_mode {
        "HTML" | "Vue" | "JSP" => "html",
        "C" | "ShaderLab" => "c",
        "HLSL" => "cpp",
        "LESS" => "css",
        _ => return None,
    })
}

/// The editor grammar of the host language `id`: its definition's `tree-sitter` name, which differs from the id
/// for some languages (`typescriptreact` is `tsx`); without one, the grammar named like the id, else a relative's.
pub fn grammar_of(host: &ide_host::Host, id: &str) -> String {
    register_grammars();
    let config = host.languages.get(&ide_core::LanguageId::new(id));
    if let Some(name) = config.as_ref().and_then(|c| c.tree_sitter.clone()) {
        return name;
    }
    if LanguageRegistry::singleton().language(id).is_none()
        && let Some(name) = config.and_then(|c| relative(c.ui_mode.as_deref()?))
    {
        return name.to_owned();
    }
    id.to_owned()
}

/// The colours of every line, as byte ranges inside that line; `lang` is a language id or a file extension.
pub fn line_styles(lang: &str, lines: &[String], cx: &App) -> Vec<LineStyles> {
    register_grammars();
    let text = lines.join("\n");
    let mut highlighter = SyntaxHighlighter::new(lang);
    highlighter.update(None, &Rope::from_str(&text), None);
    let styles = highlighter.styles(&(0..text.len()), &*theme::highlight(cx));
    let mut start = 0;
    lines
        .iter()
        .map(|line| {
            let end = start + line.len();
            let own = styles
                .iter()
                .filter(|(r, _)| r.start < end && r.end > start)
                .map(|(r, s)| (r.start.max(start) - start..r.end.min(end) - start, *s))
                .collect();
            start = end + 1;
            own
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The highlight name on `word` in `text` as the editor colours it.
    fn name_of(lang: &str, text: &str, word: &str) -> Option<String> {
        register_grammars();
        let mut highlighter = SyntaxHighlighter::try_new(lang).expect("a grammar whose query compiles");
        let at = text.find(word).expect("the word is in the text");
        let names = highlighter.capture_names(&Rope::from_str(text));
        names.iter().rev().find(|(r, _)| *r == (at..at + word.len())).map(|(_, n)| n.to_string())
    }

    /// A language, a text in it, and words of the text with the names that colour them.
    type Case = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

    #[test]
    fn bundled_grammars_the_kit_lacks_colour_the_editor() {
        let cases: &[Case] = &[
            (
                "dart",
                "// note\nclass Point { int x = 1; void move() { print('a'); } }\n",
                &[
                    ("// note", "comment"),
                    ("class", "keyword"),
                    ("Point", "type"),
                    ("1", "number"),
                    ("move", "function"),
                ],
            ),
            ("xml", "<!-- c --><a b=\"1\"/>\n", &[("<!-- c -->", "comment"), ("a", "tag"), ("b", "property")]),
            ("haskell", "module Main where\nmain = print 1 -- c\n", &[("module", "keyword"), ("1", "number")]),
            (
                "hcl",
                "# c\nresource \"a\" \"b\" {\n  size = 2\n}\n",
                &[("# c", "comment"), ("size", "property"), ("2", "number")],
            ),
            ("nix", "{ a = 1; } # c\n", &[("a", "property"), ("1", "number"), ("# c", "comment")]),
            ("objc", "@interface Foo\n- (int)size;\n@end\nint x = 3;\n", &[("@interface", "keyword"), ("3", "number")]),
            ("ocaml", "let add x = x + 1 (* c *)\n", &[("let", "keyword"), ("add", "function"), ("1", "number")]),
            ("prisma", "model User {\n  id Int\n}\n", &[("model", "keyword"), ("User", "type")]),
            (
                "odin",
                "main :: proc() {\n\tx := 1 // c\n}\n",
                &[("proc", "keyword"), ("1", "number"), ("// c", "comment")],
            ),
            ("csharp", "class A { int b = 1; }\n", &[("class", "keyword"), ("A", "type"), ("1", "number")]),
            ("swift", "let a = 1 // x\n", &[("let", "keyword"), ("1", "number"), ("// x", "comment")]),
            ("cmake", "# x\nset(A \"b\")\n", &[("# x", "comment"), ("\"b\"", "string")]),
            ("proto", "message A { string b = 1; }\n", &[("message", "keyword"), ("A", "type"), ("1", "number")]),
            ("gleam", "pub fn add(a: Int) { a + 1 }\n", &[("fn", "keyword"), ("add", "function"), ("1", "number")]),
            (
                "wgsl",
                "struct Out { pos: f32, }\nfn main() -> Out { return helper(vec2<f32>(1.0)); }\n",
                &[
                    ("struct", "keyword"),
                    ("pos", "property"),
                    ("main", "function"),
                    ("helper", "function.call"),
                    ("vec2<f32>", "type"),
                ],
            ),
            ("asm", "start:\n\tmov eax, 4\n", &[("start", "label"), ("4", "number")]),
            (
                "cfml",
                "<!--- c ---><cfset n = 1><p>text</p>\n",
                &[("<!--- c --->", "comment"), ("p", "tag"), ("1", "number")],
            ),
            ("cfscript", "function go() { return 1; }\n", &[("function", "keyword"), ("go", "function")]),
            (
                "svelte",
                "{#if ok}\n<p class=\"a\">{ok}</p>\n{/if}\n<!-- c -->\n",
                &[("if", "keyword.conditional"), ("p", "tag"), ("class", "attribute"), ("<!-- c -->", "comment")],
            ),
            ("gdscript", "func go():\n\tvar x = 1\n", &[("func", "keyword"), ("1", "number")]),
        ];
        for (lang, text, words) in cases {
            for (word, expected) in *words {
                assert_eq!(name_of(lang, text, word).as_deref(), Some(*expected), "{word} in {lang}");
            }
        }
    }
}
