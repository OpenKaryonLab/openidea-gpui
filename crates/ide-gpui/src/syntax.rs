//! Syntax colours for a few lines of text outside the editor (previews, the conflict dialog).

use crate::theme;
use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry, SyntaxHighlighter};
use gpui_kit::component::input::Rope;
use gpui_kit::{App, HighlightStyle};
use std::ops::Range;

pub type LineStyles = Vec<(Range<usize>, HighlightStyle)>;

/// The editor grammar of the host language `id`: its definition's `tree-sitter` name, which differs from the id
/// for some languages (`typescriptreact` is `tsx`); the id itself when the definition names none.
pub fn grammar_of(host: &ide_host::Host, id: &str) -> String {
    register_grammars();
    // Unity style sheets are CSS with Unity's properties; their outline is not the CSS grammar's.
    if id == "uss" {
        return "css".to_owned();
    }
    host.languages
        .get(&ide_core::LanguageId::new(id))
        .and_then(|config| config.tree_sitter.clone())
        .unwrap_or_else(|| id.to_owned())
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

/// Adds the bundled grammars the editor widget does not bring itself (F#, XML, HCL, ...) to its registry, once.
pub fn register_grammars() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for grammar in ide_language::editor_grammars() {
            if registry.language(grammar.name).is_none() {
                let config = LanguageConfig::new(grammar.name, grammar.language, vec![], &grammar.highlights, "", "");
                registry.register(grammar.name, &config);
            }
        }
        // Before the grammar's own patterns: the first one of a node names its colour.
        if let Some(mut php) = registry.language("php") {
            php.highlights = format!("{PHP_ROLES}\n{}", php.highlights).into();
            registry.register("php", &php);
        }
    });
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
}
