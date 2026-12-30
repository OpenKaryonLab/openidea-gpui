//! The editor's grammars, and syntax colours for a few lines of text outside the editor (previews, the
//! conflict dialog).

use crate::theme;
use gpui_kit::component::highlighter::{
    GrammarConfig, HighlightTheme, InjectionFinder, LanguageRegistry, SyntaxHighlighter, set_injection_finder,
};
use gpui_kit::component::input::Rope;
use gpui_kit::{App, HighlightStyle};
use std::ops::Range;

pub type LineStyles = Vec<(Range<usize>, HighlightStyle)>;

/// Registers the bundled grammars the kit does not ship, so that the editor colours their languages too.
pub fn register_grammars() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for name in ide_language::editor_grammar_names() {
            registry.update_lazy(name, move |own| {
                // Keep the kit's queries; some bundled grammars ship without one.
                own.filter(|own| !own.highlights.is_empty()).unwrap_or_else(|| {
                    let g = ide_language::editor_grammar(name).expect("bundled grammar");
                    GrammarConfig::new(g.name, g.language, Vec::new(), &g.highlights, g.injections, "")
                })
            });
        }
        // Before the grammar's own patterns: the first one of a node names its colour.
        if registry.languages().iter().any(|name| name == "php") {
            registry.update_lazy("php", |own| {
                let mut php = own.expect("registered PHP grammar");
                php.highlights = format!("{PHP_ROLES}\n{}", php.highlights).into();
                php
            });
        }
        // The strings after `language=` comments.
        set_injection_finder(InjectionFinder {
            applies: ide_language::takes_language_comments,
            find: |language, root, text| {
                let found = ide_language::comment_injections(language, root, text).into_iter();
                found.map(|(name, ranges)| (name.into(), ranges)).collect()
            },
        });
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
    // Unity style sheets are CSS with Unity's properties; their outline is not the CSS grammar's.
    if id == "uss" {
        return "css".to_owned();
    }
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

/// What the PHP grammar's own query leaves plain: attributes, class constants and enum cases, static and promoted
/// properties, `self` and the other class keywords, and the language constructs written like calls.
const PHP_ROLES: &str = r##"
((name) @keyword (#match? @keyword "^([sS][eE][lL][fF]|[pP][aA][rR][eE][nN][tT])$"))
(relative_scope) @keyword
(class_constant_access_expression (_) (name) @keyword (#eq? @keyword "class"))
(function_call_expression function: (name) @keyword
  (#match? @keyword "^([eE][mM][pP][tT][yY]|[iI][sS][sS][eE][tT]|[eE][vV][aA][lL]|[dD][iI][eE])$"))
(attribute_group ["#[" "]"] @attribute)
(attribute [(name) @attribute (qualified_name (name) @attribute)])
(class_constant_access_expression (_) (name) @constant)
(enum_case name: (name) @constant)
(scoped_property_access_expression name: (variable_name) @property)
(property_promotion_parameter name: (variable_name) @property)
"##;

/// The colours of every line, as byte ranges inside that line; `lang` is a language id or a file extension.
pub fn line_styles(lang: &str, lines: &[String], cx: &App) -> Vec<LineStyles> {
    line_styles_in(lang, lines, &theme::highlight(cx))
}

/// [`line_styles`] in the colours of `theme`, off the UI thread too.
pub(crate) fn line_styles_in(lang: &str, lines: &[String], theme: &HighlightTheme) -> Vec<LineStyles> {
    register_grammars();
    let text = lines.join("\n");
    let mut highlighter = SyntaxHighlighter::new(lang);
    highlighter.update(None, &Rope::from_str(&text), None);
    let styles = highlighter.styles(&(0..text.len()), theme);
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
    use core::prelude::v1::test;
    use gpui_kit::component::input::HighlightStyleResolver;

    struct Names;

    impl HighlightStyleResolver for Names {
        /// Each name its own weight, so a style tells which one it came from.
        fn style(&self, name: &str) -> Option<HighlightStyle> {
            let weight = match name.split('.').next()? {
                "keyword" => 100.,
                "tag" => 200.,
                "string" => 300.,
                "comment" => 400.,
                "attribute" => 500.,
                "constant" => 600.,
                "property" => 700.,
                "variable" => 800.,
                _ => return None,
            };
            Some(HighlightStyle { font_weight: Some(gpui_kit::FontWeight(weight)), ..Default::default() })
        }
    }

    #[test]
    fn php_attributes_constants_and_static_members_have_their_colours() {
        register_grammars();
        let text = "<?php\n#[Route('/a')]\nclass A extends B {\n  public static $count = 0;\n  public function __construct(private int $id, int $size) {\n    parent::go(Suit::Hearts, A::class, self::LIMIT, static::$total);\n    if (empty($size)) { $rest = B::lower; }\n  }\n}\nenum Suit { case Clubs; }\n";
        let mut highlighter = SyntaxHighlighter::new("php");
        highlighter.update(None, &Rope::from_str(text), None);
        let styles = highlighter.styles(&(0..text.len()), &Names);
        let weight = |word: &str| {
            let at = text.find(word).unwrap();
            styles.iter().find(|(r, _)| r.contains(&at)).and_then(|(_, s)| s.font_weight).map(|w| w.0)
        };
        for (word, expected) in [
            ("#[", 500.),
            ("Route", 500.),
            ("parent", 100.),
            ("Hearts", 600.),
            ("class,", 100.),
            ("self", 100.),
            ("LIMIT", 600.),
            ("static::", 100.),
            ("total", 700.),
            ("id,", 700.),
            ("size)", 800.),
            ("empty", 100.),
            ("lower", 600.),
            ("Clubs", 600.),
        ] {
            assert_eq!(weight(word), Some(expected), "{word}");
        }
    }

    #[test]
    fn bundled_grammars_the_widget_lacks_colour_text() {
        register_grammars();
        let weight = |lang: &str, text: &str, word: &str| {
            let mut highlighter = SyntaxHighlighter::new(lang);
            highlighter.update(None, &Rope::from_str(text), None);
            let at = text.find(word).unwrap();
            let styles = highlighter.styles(&(0..text.len()), &Names);
            styles.iter().find(|(r, _)| r.contains(&at)).and_then(|(_, s)| s.font_weight).map(|w| w.0)
        };
        let fsharp = "module Shop\nlet total = \"a\" // note\n";
        assert_eq!(weight("fsharp", fsharp, "let"), Some(100.));
        assert_eq!(weight("fsharp", fsharp, "\"a\""), Some(300.));
        assert_eq!(weight("fsharp", fsharp, "// note"), Some(400.));
        assert_eq!(weight("fsharp_signature", "module Shop\nval total: int\n", "val"), Some(100.));
        let xml = "<Project Sdk=\"Web\"><!-- c --></Project>\n";
        assert_eq!(weight("xml", xml, "Project"), Some(200.));
        assert_eq!(weight("xml", xml, "Web"), Some(300.));
        assert_eq!(weight("xml", xml, "<!-- c"), Some(400.));
    }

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
            (
                "dockerfile",
                "# c\nFROM rust:1 AS build\nENV KEY=\"b\"\n",
                &[("# c\n", "comment"), ("FROM", "keyword"), ("KEY", "property"), ("\"b\"", "string")],
            ),
            (
                "powershell",
                "# c\nfunction Get-It($x) { Write-Host \"a\"; return 1 }\n",
                &[
                    ("# c", "comment"),
                    ("function", "keyword"),
                    ("Get-It", "function"),
                    ("$x", "variable"),
                    ("\"a\"", "string"),
                    ("1", "number"),
                ],
            ),
            (
                "r",
                "# c\ngo <- function(x) { if (x) 1 else \"a\" }\n",
                &[
                    ("# c", "comment"),
                    ("go", "function"),
                    ("function", "keyword"),
                    ("if", "keyword"),
                    ("1", "number"),
                    ("\"a\"", "string"),
                ],
            ),
            (
                "perl",
                "package A;\n# c\nsub go { my $q = 2; return 1 }\n",
                &[
                    ("package", "keyword"),
                    ("A", "type"),
                    ("# c", "comment"),
                    ("go", "function"),
                    ("$q", "variable"),
                    ("1", "number"),
                ],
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

    /// The commands of a Dockerfile are Bash; the label of a Perl here-document names its language, in capitals.
    #[test]
    fn languages_inside_a_dockerfile_and_perl_are_coloured() {
        let theme = HighlightTheme::default_light();
        for (lang, text, word) in [
            ("dockerfile", "FROM a\nRUN if true; then echo 1; fi\n", "then"),
            ("dockerfile", "FROM a\nRUN <<EOF\nexport X=2\nEOF\n", "export"),
            ("perl", "my $q = <<SQL;\nSELECT id\nSQL\n", "SELECT"),
            ("markdown", "```SQL\nSELECT id\n```\n", "SELECT"),
        ] {
            let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
            let row = lines.iter().position(|l| l.contains(word)).unwrap();
            let at = lines[row].find(word).unwrap();
            let styles = line_styles_in(lang, &lines, &theme);
            let style = styles[row].iter().find(|(r, _)| *r == (at..at + word.len())).map(|(_, s)| *s);
            assert_eq!(style.and_then(|s| s.color), theme.style("keyword").and_then(|s| s.color), "{text}");
        }
    }

    #[test]
    fn the_string_after_a_language_comment_is_coloured_as_that_language() {
        let sql = "SELECT id FROM t";
        for (lang, before, after) in [
            ("java", "class A {\n  // language=SQL\n  String q = \"", "\";\n}"),
            ("kotlin", "// language=SQL\nval q = \"", "\"\n"),
            ("typescript", "// language=SQL\nconst q = `", "`;"),
            ("tsx", "const q = run(/* language=SQL */ '", "');"),
            ("python", "# language=SQL\nq = \"", "\"\n"),
            ("go", "package a\n\n// language=SQL\nvar q = `", "`\n"),
            ("rust", "// language=SQL\nconst A: &str = \"", "\";\n"),
            ("c", "// language=SQL\nchar *q = \"", "\";\n"),
            ("cpp", "// language=SQL\nauto q = R\"(", ")\";\n"),
            ("php", "<?php\n// language=SQL\n$q = '", "';\n"),
            // The comment wins over the language the label names.
            ("php", "<?php\n// language=SQL\n$q = <<<HTML\n", "\nHTML;\n"),
            ("yaml", "# language=SQL\nq: |\n  ", "\n"),
        ] {
            let text = format!("{before}{sql}{after}");
            assert_eq!(name_of(lang, &text, "SELECT").as_deref(), Some("keyword"), "{text}");
            let plain = text.replacen("language=SQL", "language:SQL", 1);
            assert_ne!(name_of(lang, &plain, "SELECT").as_deref(), Some("keyword"), "{plain}");
        }
    }

    #[test]
    fn an_injected_language_follows_the_edits() {
        register_grammars();
        let before = "# language=SQL\nq = \"SELECT 1\"\n";
        let after = before.replace("=SQL", "=XQL");
        let mut highlighter = SyntaxHighlighter::new("python");
        let keyword = |h: &SyntaxHighlighter| {
            let at = before.find("SELECT").unwrap();
            let styles = h.styles(&(at..at + 6), &Names);
            styles.iter().any(|(_, s)| s.font_weight == Some(gpui_kit::FontWeight(100.)))
        };
        highlighter.update(None, &Rope::from_str(before), None);
        assert!(keyword(&highlighter));
        let at = before.find("SQL").unwrap();
        let point = |c| tree_sitter::Point::new(0, c);
        let edit = tree_sitter::InputEdit {
            start_byte: at,
            old_end_byte: at + 1,
            new_end_byte: at + 1,
            start_position: point(at),
            old_end_position: point(at + 1),
            new_end_position: point(at + 1),
        };
        highlighter.update(Some(edit), &Rope::from_str(&after), None);
        assert!(!keyword(&highlighter));
        highlighter.update(Some(edit), &Rope::from_str(before), None);
        assert!(keyword(&highlighter));
    }

    #[test]
    fn literals_end_where_the_language_ends_them() {
        register_grammars();
        let mut wrong = Vec::new();
        // The first text is read as a string, the word `after` past it as code.
        for (lang, text, string) in [
            ("kotlin", "val a = \"\"\"say \"hi\"\"\"\"\nval after = 2\n", "say"),
            ("scala", "val a = \"\"\"say \"hi\"\"\"\"\nval after = 2\n", "say"),
            ("ruby", "x = <<~SQL.squish\n  it's (\nSQL\nafter = 1\n", "it's"),
            ("ruby", "foo(<<~A, <<~'B b')\n  it's\nB b\nA\n  two\"\nB b\nafter = 1\n", "two"),
            ("ruby", "x = %q(a (b) \")\nafter = 1\n", "(b)"),
            ("ocaml", "let a = '\"' and s = \"text\"\nlet after = 1\n", "text"),
            ("ocaml", "let a = {x|it's \"|x}\nlet after = 1\n", "it's"),
            ("fsharp", "let a = '\"'\nlet s = @\"c:\\\"\nlet after = 1\n", "c:"),
            ("swift", "let a = #\"say \"hi\" \\n\"#\nlet after = 1\n", "say"),
            ("bash", "(( flags |= 1 << 3 ))\nx='text'\nafter=1\n", "text"),
            ("bash", "a[1<<2]='text'\nafter=1\n", "text"),
            ("bash", "x=$((1 << 2)); y='text'\nafter=1\n", "text"),
        ] {
            let names = SyntaxHighlighter::try_new(lang).expect(lang).capture_names(&Rope::from_str(text));
            let quoted = |at: usize| {
                names.iter().any(|(r, n)| r.contains(&at) && (n.starts_with("string") || n.starts_with("comment")))
            };
            if !quoted(text.find(string).unwrap()) || quoted(text.find("after").unwrap()) {
                wrong.push(format!("{lang}: {text}\n{names:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    }
}
