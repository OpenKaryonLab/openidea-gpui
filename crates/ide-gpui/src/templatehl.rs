//! Highlighting for languages without a grammar of their own: templates whose tags stand in HTML (Twig, Blade) or
//! in plain text (T4), Unity's shaders and YAML assets, and HTTP request files. Like Helm templates, a language's constructs are
//! blanked out before the text around them is parsed, and coloured on their own. The formats `linehl` reads line by line
//! are registered here too.

use crate::helm::{Split, Token, ident_len, layered_factory, string_end};
use gpui_kit::component::input::InputHighlighterFactory;
use std::ops::Range;

/// The editor's highlighter for `language`, when it is one of these.
pub fn factory(language: &str) -> Option<InputHighlighterFactory> {
    let (language, base, split): (&'static str, &'static str, Split) = match language {
        crate::helm::LANGUAGE => return Some(crate::helm::highlighter_factory()),
        "twig" => ("twig", "html", twig),
        "gohtml" => ("gohtml", "html", crate::helm::split),
        "blade" => ("blade", "html", blade),
        "t4" => ("t4", "text", t4),
        "hlsl" => ("hlsl", "text", hlsl),
        "shaderlab" => ("shaderlab", "text", shaderlab),
        "unity-yaml" => ("unity-yaml", "yaml", unity_yaml),
        "go.mod" => ("go.mod", "text", crate::linehl::go_mod),
        "go.work" => ("go.work", "text", crate::linehl::go_mod),
        "textproto" => ("textproto", "text", crate::linehl::textproto),
        "asciidoc" => ("asciidoc", "text", crate::linehl::asciidoc),
        "gherkin" => ("gherkin", "text", crate::linehl::gherkin),
        "http" => ("http", "text", http),
        _ => return None,
    };
    Some(layered_factory(language, base, split))
}

/// What a small tokenizer needs to know about the code inside a construct.
struct Code {
    keyword: fn(&str) -> bool,
    ty: fn(&str) -> bool,
    constant: fn(&str) -> bool,
    line_comments: &'static [&'static str],
    /// `#if` and `#include` lines.
    directives: bool,
    /// `` `text` `` over several lines.
    backticks: bool,
}

struct Lexer<'a> {
    text: &'a str,
    masked: Vec<u8>,
    regions: Vec<Range<usize>>,
    tokens: Vec<Token>,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, masked: text.as_bytes().to_vec(), regions: Vec::new(), tokens: Vec::new() }
    }

    fn finish(self) -> (String, Vec<Range<usize>>, Vec<Token>) {
        // Whole UTF-8 sequences were replaced byte by byte with spaces, so this cannot fail.
        (String::from_utf8(self.masked).unwrap_or_default(), self.regions, self.tokens)
    }

    /// Takes `range` out of the text around it; its tokens follow.
    fn region(&mut self, range: Range<usize>) {
        for b in &mut self.masked[range.clone()] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
        self.regions.push(range);
    }

    fn token(&mut self, range: Range<usize>, name: &'static str) {
        if range.is_empty() {
            return;
        }
        match self.tokens.last_mut() {
            Some((last, n)) if last.end == range.start && *n == name => last.end = range.end,
            _ => self.tokens.push((range, name)),
        }
    }

    /// The end of the construct whose closing delimiter `close` follows `from`, and whether it is there.
    fn close(&self, from: usize, close: &str) -> (usize, bool) {
        self.text[from..].find(close).map_or((self.text.len(), false), |at| (from + at, true))
    }

    /// As [`Self::close`], not taking a delimiter inside a quoted string.
    fn close_code(&self, from: usize, close: &str) -> (usize, bool) {
        let bytes = self.text.as_bytes();
        let mut i = from;
        while i < bytes.len() {
            match bytes[i] {
                _ if bytes[i..].starts_with(close.as_bytes()) => return (i, true),
                b'"' | b'\'' => i = string_end(bytes, i),
                _ => i += 1,
            }
        }
        (self.text.len(), false)
    }

    /// `open` code `close` at `start`: the delimiters and the code between them. Returns where it ends.
    fn tag(&mut self, start: usize, open: usize, close: &str, code: &Code) -> usize {
        let body_end = self.close_code(start + open, close).0;
        self.tag_to(start, open, body_end, close.len(), code)
    }

    /// As [`Self::tag`] with the place of the closing delimiter known: the end of the text when there is none.
    fn tag_to(&mut self, start: usize, open: usize, body_end: usize, close: usize, code: &Code) -> usize {
        let end = (body_end + close).min(self.text.len());
        self.region(start..end);
        self.token(start..start + open, "punctuation.special");
        self.code(start + open..body_end, code);
        self.token(body_end..end, "punctuation.special");
        end
    }

    fn comment(&mut self, start: usize, open: usize, close: &str) -> usize {
        let (body_end, closed) = self.close(start + open, close);
        let end = if closed { body_end + close.len() } else { body_end };
        self.region(start..end);
        self.token(start..end, "comment");
        end
    }

    fn code(&mut self, range: Range<usize>, code: &Code) {
        let text = self.text;
        let bytes = &text.as_bytes()[..range.end];
        let mut i = range.start;
        let mut member = false;
        while i < range.end {
            let rest = &text[i..range.end];
            let line_end = || i + rest.find('\n').unwrap_or(rest.len());
            let was_member = std::mem::take(&mut member);
            let (end, name) = if rest.starts_with("/*") {
                (rest.find("*/").map_or(range.end, |at| i + at + 2), "comment")
            } else if code.line_comments.iter().any(|c| rest.starts_with(c)) && !rest.starts_with("#[") {
                (line_end(), "comment")
            } else {
                match bytes[i] {
                    b'#' if code.directives && text[..i].rsplit('\n').next().is_some_and(|l| l.trim().is_empty()) => {
                        let line = &text[i..line_end()];
                        (i + line.find("//").or(line.find("/*")).unwrap_or(line.len()), "preproc")
                    }
                    b' ' | b'\t' | b'\r' | b'\n' => {
                        member = was_member;
                        (i + 1, "")
                    }
                    b'"' | b'\'' => (string_end(bytes, i), "string"),
                    b'`' if code.backticks => (string_end(bytes, i), "string"),
                    b'0'..=b'9' => {
                        let len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'));
                        (i + len.count(), "number")
                    }
                    b'$' if ident_len(&bytes[i + 1..]) > 0 => (i + 1 + ident_len(&bytes[i + 1..]), "variable"),
                    c if c.is_ascii_alphabetic() || c == b'_' => {
                        let end = i + ident_len(&bytes[i..]);
                        let word = &text[i..end];
                        let call = text[end..range.end].trim_start().starts_with('(');
                        let name = match () {
                            _ if was_member && call => "function.method",
                            _ if was_member => "property",
                            _ if (code.keyword)(word) => "keyword",
                            _ if (code.constant)(word) => "constant.builtin",
                            _ if (code.ty)(word) => "type",
                            _ if call => "function.call",
                            _ => "variable",
                        };
                        (end, name)
                    }
                    b'(' | b')' | b'[' | b']' | b'{' | b'}' => (i + 1, "punctuation.bracket"),
                    b',' | b';' => (i + 1, "punctuation.delimiter"),
                    _ if rest.starts_with("->") || rest.starts_with("::") => {
                        member = true;
                        (i + 2, "operator")
                    }
                    b'.' => {
                        member = true;
                        (i + 1, "operator")
                    }
                    c if c.is_ascii_punctuation() => (i + 1, "operator"),
                    _ => (i + rest.chars().next().map_or(1, char::len_utf8), ""),
                }
            };
            let end = end.clamp(i + 1, range.end);
            self.token(i..end, name);
            i = end;
        }
    }
}

fn none(_: &str) -> bool {
    false
}

fn capitalized(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_uppercase())
}

const PHP: Code = Code {
    keyword: |w| {
        const WORDS: &[&str] = &[
            "abstract",
            "and",
            "array",
            "as",
            "break",
            "callable",
            "case",
            "catch",
            "class",
            "clone",
            "const",
            "continue",
            "declare",
            "default",
            "do",
            "echo",
            "else",
            "elseif",
            "empty",
            "enum",
            "extends",
            "final",
            "finally",
            "fn",
            "for",
            "foreach",
            "function",
            "global",
            "goto",
            "if",
            "implements",
            "include",
            "instanceof",
            "insteadof",
            "interface",
            "isset",
            "list",
            "match",
            "namespace",
            "new",
            "or",
            "print",
            "private",
            "protected",
            "public",
            "readonly",
            "require",
            "return",
            "static",
            "switch",
            "throw",
            "trait",
            "try",
            "unset",
            "use",
            "var",
            "while",
            "xor",
            "yield",
        ];
        WORDS.iter().any(|k| k.eq_ignore_ascii_case(w))
    },
    ty: capitalized,
    constant: |w| ["true", "false", "null", "self", "parent"].iter().any(|k| k.eq_ignore_ascii_case(w)),
    line_comments: &["//", "#"],
    directives: false,
    backticks: false,
};

fn twig_keyword(word: &str) -> bool {
    const TAGS: &[&str] = &[
        "apply",
        "autoescape",
        "block",
        "cache",
        "embed",
        "for",
        "form_theme",
        "guard",
        "if",
        "macro",
        "sandbox",
        "set",
        "stopwatch",
        "trans",
        "verbatim",
        "with",
    ];
    const WORDS: &[&str] = &[
        "deprecated",
        "do",
        "extends",
        "flush",
        "from",
        "import",
        "include",
        "trans_default_domain",
        "types",
        "use",
        "else",
        "elseif",
        "in",
        "is",
        "not",
        "and",
        "or",
        "xor",
        "as",
        "only",
        "ignore",
        "missing",
        "matches",
        "starts",
        "ends",
    ];
    TAGS.contains(&word) || WORDS.contains(&word) || word.strip_prefix("end").is_some_and(|w| TAGS.contains(&w))
}

const TWIG: Code = Code {
    keyword: twig_keyword,
    ty: none,
    constant: |w| matches!(w, "true" | "false" | "null" | "none" | "_self" | "_context" | "_charset" | "loop"),
    line_comments: &[],
    directives: false,
    backticks: false,
};

const CSHARP: Code = Code {
    keyword: |w| {
        const WORDS: &[&str] = &[
            "abstract",
            "as",
            "async",
            "await",
            "base",
            "break",
            "case",
            "catch",
            "checked",
            "class",
            "const",
            "continue",
            "default",
            "delegate",
            "do",
            "else",
            "enum",
            "event",
            "explicit",
            "extern",
            "finally",
            "fixed",
            "for",
            "foreach",
            "goto",
            "if",
            "implicit",
            "in",
            "interface",
            "internal",
            "is",
            "lock",
            "namespace",
            "new",
            "operator",
            "out",
            "override",
            "params",
            "private",
            "protected",
            "public",
            "readonly",
            "record",
            "ref",
            "return",
            "sealed",
            "sizeof",
            "stackalloc",
            "static",
            "struct",
            "switch",
            "this",
            "throw",
            "try",
            "typeof",
            "unchecked",
            "unsafe",
            "using",
            "var",
            "virtual",
            "volatile",
            "when",
            "where",
            "while",
            "yield",
        ];
        WORDS.contains(&w)
    },
    ty: |w| {
        const BUILTIN: &[&str] = &[
            "bool", "byte", "char", "decimal", "double", "dynamic", "float", "int", "long", "nint", "nuint", "object",
            "sbyte", "short", "string", "uint", "ulong", "ushort", "void",
        ];
        BUILTIN.contains(&w) || capitalized(w)
    },
    constant: |w| matches!(w, "true" | "false" | "null"),
    line_comments: &["//"],
    directives: false,
    backticks: false,
};

const HLSL: Code = Code {
    keyword: |w| {
        const WORDS: &[&str] = &[
            "break",
            "case",
            "cbuffer",
            "centroid",
            "class",
            "column_major",
            "const",
            "continue",
            "default",
            "discard",
            "do",
            "else",
            "export",
            "extern",
            "for",
            "globallycoherent",
            "groupshared",
            "if",
            "in",
            "inline",
            "inout",
            "interface",
            "linear",
            "namespace",
            "nointerpolation",
            "noperspective",
            "out",
            "packoffset",
            "precise",
            "register",
            "return",
            "row_major",
            "sample",
            "shared",
            "snorm",
            "static",
            "struct",
            "switch",
            "tbuffer",
            "typedef",
            "uniform",
            "unorm",
            "volatile",
            "while",
        ];
        WORDS.contains(&w)
    },
    ty: hlsl_type,
    constant: |w| {
        const SEMANTICS: &[&str] = &[
            "POSITION",
            "NORMAL",
            "TANGENT",
            "BINORMAL",
            "TEXCOORD",
            "COLOR",
            "BLENDWEIGHT",
            "BLENDINDICES",
            "PSIZE",
            "VPOS",
            "VFACE",
        ];
        matches!(w, "true" | "false" | "NULL")
            || w.starts_with("SV_")
            || SEMANTICS.contains(&w.trim_end_matches(|c: char| c.is_ascii_digit()))
    },
    line_comments: &["//"],
    directives: true,
    backticks: false,
};

/// `float`, `float3`, `float4x4`, ... and the buffer, texture and sampler types.
fn hlsl_type(word: &str) -> bool {
    const SCALARS: &[&str] = &[
        "bool",
        "int",
        "uint",
        "dword",
        "half",
        "fixed",
        "float",
        "double",
        "min16float",
        "min10float",
        "min16int",
        "min12int",
        "min16uint",
    ];
    const OBJECTS: &[&str] = &["Buffer", "Texture", "SamplerState", "SamplerComparisonState", "sampler", "Stream"];
    let dims = |rest: &str| {
        let digit = |c: &u8| (b'1'..=b'4').contains(c);
        match rest.as_bytes() {
            [] => true,
            [a] => digit(a),
            [a, b'x', b] => digit(a) && digit(b),
            _ => false,
        }
    };
    matches!(word, "void" | "string" | "vector" | "matrix" | "InputPatch" | "OutputPatch")
        || SCALARS.iter().any(|s| word.strip_prefix(s).is_some_and(dims))
        || OBJECTS.iter().any(|o| word.contains(o) && !word.contains('_'))
}

const SHADERLAB: Code = Code {
    keyword: |w| {
        const WORDS: &[&str] = &[
            "shader",
            "properties",
            "subshader",
            "pass",
            "category",
            "tags",
            "lod",
            "name",
            "usepass",
            "grabpass",
            "fallback",
            "customeditor",
            "dependency",
            "packagerequirements",
            "cull",
            "zwrite",
            "ztest",
            "zclip",
            "offset",
            "blend",
            "blendop",
            "colormask",
            "alphatomask",
            "conservative",
            "stencil",
            "ref",
            "readmask",
            "writemask",
            "comp",
            "fail",
            "zfail",
            "lighting",
            "fog",
            "mode",
            "material",
            "settexture",
            "bindchannels",
        ];
        WORDS.iter().any(|k| k.eq_ignore_ascii_case(w))
    },
    ty: |w| {
        matches!(
            w,
            "Color"
                | "Vector"
                | "Float"
                | "Int"
                | "Integer"
                | "Range"
                | "2D"
                | "3D"
                | "Cube"
                | "CubeArray"
                | "Any"
                | "2DArray"
                | "3DArray"
        )
    },
    constant: |w| {
        const WORDS: &[&str] = &[
            "on", "off", "back", "front", "less", "greater", "lequal", "gequal", "equal", "notequal", "always",
            "never", "zero", "one", "keep", "replace",
        ];
        WORDS.iter().any(|k| k.eq_ignore_ascii_case(w))
    },
    line_comments: &["//"],
    directives: true,
    backticks: false,
};

fn twig(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    let mut lexer = Lexer::new(text);
    let mut at = 0;
    while let Some(found) = text[at..].find('{') {
        let start = at + found;
        // `{{-` and `{%~`: the whitespace modifiers belong to the delimiter.
        let open = 2 + usize::from(matches!(text.as_bytes().get(start + 2), Some(b'-' | b'~')));
        at = match text.as_bytes().get(start + 1) {
            Some(b'#') => lexer.comment(start, 2, "#}"),
            Some(b'{') => {
                let body_end =
                    twig_close(text, start + open, "}}").unwrap_or_else(|| lexer.close_code(start + open, "}}").0);
                lexer.tag_to(start, open, body_end, 2, &TWIG)
            }
            Some(b'%') => {
                let body_end =
                    twig_close(text, start + open, "%}").unwrap_or_else(|| lexer.close_code(start + open, "%}").0);
                let end = lexer.tag_to(start, open, body_end, 2, &TWIG);
                // The text up to the closing tag is printed as it is written.
                let raw = text[start + open..body_end].trim_matches(|c: char| c.is_whitespace() || "-~".contains(c));
                if raw == "verbatim" { twig_verbatim_end(text, end) } else { end }
            }
            _ => start + 1,
        };
    }
    lexer.finish()
}

/// Where the delimiter `close` of a Twig tag stands; not in a string, nor within brackets: `{{ {a: {b: 1}} }}`.
fn twig_close(text: &str, from: usize, close: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut i, mut depth) = (from, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            _ if depth == 0 && bytes[i..].starts_with(close.as_bytes()) => return Some(i),
            b'"' | b'\'' => {
                i = string_end(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Where the `{% endverbatim %}` after `from` starts.
fn twig_verbatim_end(text: &str, from: usize) -> usize {
    text[from..]
        .match_indices("{%")
        .find(|(at, _)| {
            let tag = text[from + at + 2..].trim_start_matches(['-', '~']).trim_start();
            tag.strip_prefix("endverbatim").is_some_and(|rest| ident_len(rest.as_bytes()) == 0)
        })
        .map_or(text.len(), |(at, _)| from + at)
}

/// Laravel's own directives, in lower case: it finds them by PHP method name, so `@endIf` and `@endif` are the same.
const BLADE_DIRECTIVES: &str = "append auth aware bool break can canany cannot case checked choice class component componentfirst continue csrf \
    dd default disabled dump each else elseauth elsecan elsecanany elsecannot elseguest elseif elsepush \
    elsepushif empty endauth endcan endcanany endcannot endcomponent endcomponentclass endcomponentfirst endcontext \
    endempty endenv enderror endfor endforeach endforelse endfragment endguest endif endisset endlang endonce \
    endprepend endprependonce endproduction endpush endpushif endpushonce endsection endsession endslot endswitch \
    endunless endwhile env error extends extendsfirst fonts for foreach forelse fragment guest hassection hasstack \
    if include includefirst includeif includeisolated includeunless includewhen inject isset js json lang method \
    once overwrite parent php prepend prependonce production props push pushif pushonce readonly required section \
    sectionmissing selected session show slot stack stop style switch unless unset use vite vitereactrefresh while \
    yield";

/// Whether `word` is one of Blade's directives; other `@words` (an e-mail address, Alpine's `@click`) are HTML.
fn blade_directive(word: &str, arguments: bool) -> bool {
    // Matched by their exact name: raw blocks and those Livewire registers.
    const EXACT: &[&str] = &["endphp", "endverbatim", "livewire", "livewireScripts", "livewireStyles", "verbatim"];
    let lower = word.to_ascii_lowercase();
    // `@context` on its own is the JSON-LD key.
    EXACT.contains(&word) || BLADE_DIRECTIVES.split(' ').any(|w| w == lower) || arguments && lower == "context"
}

fn blade(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    let bytes = text.as_bytes();
    let mut lexer = Lexer::new(text);
    let mut at = 0;
    while let Some(found) = text[at..].find(['{', '@', '<']) {
        let start = at + found;
        let rest = &text[start..];
        at = if rest.starts_with("{{--") {
            lexer.comment(start, 4, "--}}")
        } else if rest.starts_with("{{") {
            lexer.tag(start, 2, "}}", &PHP)
        } else if rest.starts_with("{!!") {
            lexer.tag(start, 3, "!!}", &PHP)
        } else if rest.starts_with("<?php") || rest.starts_with("<?=") {
            lexer.tag(start, if rest.starts_with("<?=") { 3 } else { 5 }, "?>", &PHP)
        } else if rest.starts_with("@{{") || rest.starts_with("@@") || rest.starts_with("@{!!") {
            // Escaped: printed as it is written, up to the end of the braces.
            let close = if rest.starts_with("@@") { "" } else { "}" };
            if close.is_empty() { start + 2 } else { lexer.close(start, close).0 }
        } else if bytes[start] == b'@' && !bytes[..start].last().is_some_and(|b| b.is_ascii_alphanumeric()) {
            let end = start + 1 + ident_len(&bytes[start + 1..]);
            let arguments = text[end..].trim_start_matches([' ', '\t']).starts_with('(');
            if blade_directive(&text[start + 1..end], arguments) { directive(&mut lexer, start, end) } else { end }
        } else {
            start + 1
        };
    }
    lexer.finish()
}

/// `@if (…)`, `@php … @endphp`, `@verbatim … @endverbatim` at `start..name_end`.
fn directive(lexer: &mut Lexer, start: usize, name_end: usize) -> usize {
    let text = lexer.text;
    let args = name_end + text[name_end..].bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
    let (code, end) = if text[args..].starts_with('(') {
        let end = matching_paren(text, args);
        (name_end..end, end)
    } else if &text[start..name_end] == "@php" {
        let end = lexer.close(name_end, "@endphp").0;
        (name_end..end, end)
    } else {
        (name_end..name_end, name_end)
    };
    lexer.region(start..end);
    lexer.token(start..name_end, "keyword");
    lexer.code(code, &PHP);
    if &text[start..name_end] == "@verbatim" { lexer.close(end, "@endverbatim").0 } else { end }
}

fn matching_paren(text: &str, open: usize) -> usize {
    let bytes = text.as_bytes();
    let (mut i, mut depth) = (open, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = string_end(bytes, i);
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn t4(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    let mut lexer = Lexer::new(text);
    let mut at = 0;
    while let Some(found) = text[at..].find("<#") {
        let start = at + found;
        at = match text.as_bytes().get(start + 2) {
            // `\<#` is text.
            _ if text[..start].ends_with('\\') => start + 2,
            Some(b'@') => {
                let (body_end, closed) = lexer.close_code(start + 3, "#>");
                let end = if closed { body_end + 2 } else { body_end };
                lexer.region(start..end);
                lexer.token(start..start + 3, "punctuation.special");
                attributes(&mut lexer, start + 3..body_end);
                lexer.token(body_end..end, "punctuation.special");
                end
            }
            Some(b'=' | b'+') => lexer.tag(start, 3, "#>", &CSHARP),
            _ => lexer.tag(start, 2, "#>", &CSHARP),
        };
    }
    lexer.finish()
}

/// `name attribute="value"` of a T4 directive.
fn attributes(lexer: &mut Lexer, range: Range<usize>) {
    let bytes = &lexer.text.as_bytes()[..range.end];
    let (mut i, mut name) = (range.start, "keyword");
    while i < range.end {
        let word = ident_len(&bytes[i..]);
        let (end, kind) = match bytes[i] {
            _ if word > 0 => (i + word, std::mem::replace(&mut name, "property")),
            b'"' | b'\'' => (string_end(bytes, i), "string"),
            b'=' => (i + 1, "operator"),
            _ => (i + lexer.text[i..].chars().next().map_or(1, char::len_utf8), ""),
        };
        let end = end.min(range.end);
        lexer.token(i..end, kind);
        i = end;
    }
}

fn hlsl(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    let mut lexer = Lexer::new(text);
    lexer.region(0..text.len());
    lexer.code(0..text.len(), &HLSL);
    lexer.finish()
}

fn shaderlab(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    const OPEN: &[&str] = &["HLSLPROGRAM", "HLSLINCLUDE", "CGPROGRAM", "CGINCLUDE", "GLSLPROGRAM", "GLSLINCLUDE"];
    const CLOSE: &[&str] = &["ENDHLSL", "ENDCG", "ENDGLSL"];
    let first = |from: usize, words: &[&str]| {
        words.iter().filter_map(|w| text[from..].find(w).map(|at| (from + at, w.len()))).min()
    };
    let mut lexer = Lexer::new(text);
    lexer.region(0..text.len());
    let mut at = 0;
    while let Some((open, len)) = first(at, OPEN) {
        lexer.code(at..open, &SHADERLAB);
        lexer.token(open..open + len, "keyword");
        let (close, close_len) = first(open + len, CLOSE).unwrap_or((text.len(), 0));
        lexer.code(open + len..close, &HLSL);
        lexer.token(close..close + close_len, "keyword");
        at = close + close_len;
    }
    lexer.code(at..text.len(), &SHADERLAB);
    lexer.finish()
}

/// YAML whose `%YAML`, `%TAG` and `--- !u!<class> &<id>` lines are Unity's.
fn unity_yaml(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    let mut lexer = Lexer::new(text);
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let end = start + line.trim_end_matches(['\r', '\n']).len();
        if line.starts_with('%') {
            lexer.region(start..end);
            lexer.token(start..end, "preproc");
        } else if line.starts_with("--- !u!") {
            lexer.region(start..end);
            let mut at = start;
            for (i, word) in text[start..end].split_inclusive(' ').enumerate() {
                let name = match i {
                    0 => "punctuation.special",
                    1 => "type",
                    _ if word.starts_with('&') => "label",
                    _ => "keyword",
                };
                lexer.token(at..at + word.len(), name);
                at += word.len();
            }
        }
        start += line.len();
    }
    lexer.finish()
}

const JAVASCRIPT: Code = Code {
    keyword: |w| {
        const WORDS: &[&str] = &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "delete",
            "do",
            "else",
            "extends",
            "finally",
            "for",
            "function",
            "if",
            "in",
            "instanceof",
            "let",
            "new",
            "of",
            "return",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "try",
            "typeof",
            "var",
            "void",
            "while",
            "yield",
        ];
        WORDS.contains(&w)
    },
    ty: none,
    constant: |w| matches!(w, "true" | "false" | "null" | "undefined" | "NaN" | "Infinity"),
    line_comments: &["//"],
    directives: false,
    backticks: true,
};

/// Where the inline script that `line` opens starts (after `< {%` or `> {%`), and which of the two it is.
pub(crate) fn script_open(line: &str) -> Option<(usize, char)> {
    let rest = line.trim_start();
    let kind = rest.chars().next().filter(|c| matches!(c, '<' | '>'))?;
    let after = &rest[1..];
    let code = after.trim_start().strip_prefix("{%")?;
    after.starts_with(char::is_whitespace).then(|| (line.len() - code.len(), kind))
}

/// `METHOD` of a request line: a standard one, or an extension method before an address.
pub(crate) fn request_method(line: &str) -> Option<&str> {
    let (method, target) = line.split_once(char::is_whitespace)?;
    let mut bytes = method.bytes();
    let custom = bytes.next().is_some_and(|b| b.is_ascii_uppercase())
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'));
    let standard = ide_http::parse::METHODS.contains(&method) && !target.trim().is_empty();
    (standard || custom && address(target.trim_start())).then_some(method)
}

/// Whether an address without a method starts here.
pub(crate) fn address(text: &str) -> bool {
    ["http://", "https://", "{{"].iter().any(|p| text.starts_with(p))
        || text.starts_with('/') && !text.starts_with("//")
}

#[derive(PartialEq)]
enum Part {
    Preamble,
    Headers,
    Body,
}

impl Lexer<'_> {
    /// `range` as `name`, its `{{variables}}` apart.
    fn with_variables(&mut self, range: Range<usize>, name: &'static str) {
        let mut at = range.start;
        while let Some(open) = self.text[at..range.end].find("{{").map(|i| at + i) {
            let end = self.text[open..range.end].find("}}").map_or(range.end, |i| open + i + 2);
            self.token(at..open, name);
            self.token(open..end, "variable.special");
            at = end;
        }
        self.token(at..range.end, name);
    }

    /// The target of a request from `start`, a protocol version at its end apart.
    fn request_target(&mut self, start: usize, end: usize) {
        let target = self.text[start..end].trim_end();
        let version = target.rfind(char::is_whitespace).filter(|i| target[i + 1..].starts_with("HTTP/"));
        let url_end = version.map_or(end, |i| start + i);
        self.with_variables(start..url_end, "link_uri");
        self.token(url_end..end, "keyword");
    }

    /// A line of a JSON body; `{{variables}}` may stand anywhere in it.
    fn json_line(&mut self, range: Range<usize>) {
        let (text, bytes) = (self.text, &self.text.as_bytes()[..range.end]);
        let mut i = range.start;
        while i < range.end {
            let rest = &text[i..range.end];
            let (end, name) = match bytes[i] {
                b'{' if rest.starts_with("{{") => {
                    (rest.find("}}").map_or(range.end, |at| i + at + 2), "variable.special")
                }
                b'"' => {
                    let end = string_end(bytes, i).min(range.end);
                    let key = text[end..range.end].trim_start().starts_with(':');
                    self.with_variables(i..end, if key { "property" } else { "string" });
                    i = end;
                    continue;
                }
                b'-' | b'0'..=b'9' => {
                    let number = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-');
                    (i + bytes[i..].iter().take_while(|b| number(b)).count(), "number")
                }
                c if c.is_ascii_alphabetic() => (i + ident_len(&bytes[i..]), "constant.builtin"),
                _ => (i + rest.chars().next().map_or(1, char::len_utf8), ""),
            };
            self.token(i..end, name);
            i = end;
        }
    }
}

/// `.http` files: the requests, and the JavaScript of their scripts.
pub(crate) fn http(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    let mut lexer = Lexer::new(text);
    lexer.region(0..text.len());
    let mut part = Part::Preamble;
    let mut json: Option<bool> = None;
    // The target so far ends in `?` or `&`: an indented line goes on with it.
    let mut target_open = false;
    let mut start = 0;
    while start < text.len() {
        let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
        let line = &text[start..line_end];
        let next = line_end + 1;
        let trimmed = line.trim_start();
        let at = line_end - trimmed.len();
        let comment = trimmed.starts_with('#') || trimmed.starts_with("//");
        if trimmed.starts_with("###") {
            lexer.token(start..line_end, "title");
            (part, json, target_open) = (Part::Preamble, None, false);
        } else if let Some((open, _)) = script_open(line) {
            let from = start + open;
            // The first `%}` closes a script, even inside a string; a separator always does.
            let separator = text[line_end..].match_indices('\n').map(|(i, _)| line_end + i + 1);
            let limit = separator
                .take_while(|i| *i < text.len())
                .find(|i| text[*i..].trim_start_matches([' ', '\t']).starts_with("###"))
                .unwrap_or(text.len());
            let close = text[from..limit].find("%}").map(|i| from + i);
            lexer.token(at..from, "punctuation.special");
            lexer.code(from..close.unwrap_or(limit), &JAVASCRIPT);
            let Some(close) = close else {
                start = limit;
                continue;
            };
            let end = text[close..].find('\n').map_or(text.len(), |i| close + i);
            lexer.token(close..end, "punctuation.special");
            start = end + 1;
            continue;
        } else if trimmed.trim_end().is_empty() {
            if part == Part::Headers {
                part = Part::Body;
            }
        } else if part == Part::Preamble {
            let directive = ["import", "run"]
                .iter()
                .find(|d| line.strip_prefix(**d).is_some_and(|rest| rest.starts_with([' ', '\t'])));
            if comment {
                lexer.token(at..line_end, "comment");
            } else if let (true, Some(eq)) = (trimmed.starts_with('@'), trimmed.find('=')) {
                lexer.token(at..at + eq, "variable.special");
                lexer.token(at + eq..at + eq + 1, "operator");
                lexer.with_variables(at + eq + 1..line_end, "string");
            } else if let Some(directive) = directive {
                lexer.token(start..start + directive.len(), "keyword");
                lexer.with_variables(start + directive.len()..line_end, "link_uri");
            } else {
                let method = request_method(trimmed).map_or(0, str::len);
                if method > 0 || address(trimmed) {
                    lexer.token(at..at + method, "keyword");
                    lexer.request_target(at + method, line_end);
                    target_open = trimmed.trim_end().ends_with(['?', '&']);
                    part = Part::Headers;
                }
            }
        } else if part == Part::Headers {
            if at > start && (trimmed.starts_with(['?', '&', '/']) && !comment || target_open) {
                lexer.request_target(at, line_end);
                target_open = trimmed.trim_end().ends_with(['?', '&']);
            } else if comment {
                lexer.token(at..line_end, "comment");
            } else if let Some(colon) = line.find(':').filter(|i| !line[..*i].contains(char::is_whitespace)) {
                if line[..colon].eq_ignore_ascii_case("content-type") {
                    let media = line[colon + 1..].split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
                    json = Some(media.ends_with("/json") || media.ends_with("+json"));
                }
                lexer.token(start..start + colon, "property");
                lexer.with_variables(start + colon + 1..line_end, "string");
            }
        } else if ["<> ", ">> ", ">>! ", "> ", "< ", "<@"].iter().any(|m| trimmed.starts_with(m)) {
            lexer.token(at..line_end, "punctuation.special");
        } else if *json.get_or_insert_with(|| trimmed.starts_with(['[', '{']) && !trimmed.starts_with("{{")) {
            lexer.json_line(start..line_end);
        } else {
            lexer.with_variables(start..line_end, "");
        }
        start = next;
    }
    let (masked, regions, tokens) = lexer.finish();
    // The pieces cover the whole text.
    let mut covered = Vec::with_capacity(tokens.len() * 2);
    let mut at = 0;
    for (range, name) in tokens {
        if at < range.start {
            covered.push((at..range.start, ""));
        }
        at = range.end;
        covered.push((range, name));
    }
    if at < text.len() {
        covered.push((at..text.len(), ""));
    }
    (masked, regions, covered)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The named pieces of `text`; the split keeps every byte offset and colours only its own constructs.
    fn named(split: Split, text: &str) -> Vec<(String, &'static str)> {
        let (masked, regions, tokens) = split(text);
        assert_eq!(masked.len(), text.len());
        assert_eq!(masked.matches('\n').count(), text.matches('\n').count());
        let mut last = 0;
        for (r, _) in &tokens {
            assert!(r.start >= last, "tokens are in order");
            assert!(
                regions.iter().any(|a| a.start <= r.start && r.end <= a.end),
                "{:?} is in a construct",
                &text[r.clone()]
            );
            last = r.end;
        }
        tokens.iter().filter(|(_, n)| !n.is_empty()).map(|(r, n)| (text[r.clone()].trim().to_owned(), *n)).collect()
    }

    fn has(tokens: &[(String, &'static str)], text: &str, name: &str) {
        assert!(tokens.iter().any(|(t, n)| t == text && *n == name), "{text} is not {name}: {tokens:?}");
    }

    #[test]
    fn go_html_actions_leave_the_markup_around_them() {
        let text = "<p class=\"a\">{{/* note */}}{{ if .Name }}{{ .Name }}{{ end }}</p>";
        let tokens = named(crate::helm::split, text);
        assert!(tokens.contains(&("{{/* note */}}".to_owned(), "comment")), "{tokens:?}");
        assert!(
            tokens.contains(&("if".to_owned(), "keyword")) && tokens.contains(&(".Name".to_owned(), "variable")),
            "{tokens:?}"
        );
        let (masked, ..) = crate::helm::split(text);
        assert_eq!(masked.trim_end_matches("</p>").trim_end(), "<p class=\"a\">");
        assert!(factory("gohtml").is_some());
    }

    #[test]
    fn twig_tags_expressions_and_comments() {
        let text = "<p>{{ user.name|upper }}</p>\n{% if ok and path('home') == \"%}\" %}é{% endif %}{# off #}";
        let tokens = named(twig, text);
        for (t, n) in [
            ("user", "variable"),
            ("name", "property"),
            ("if", "keyword"),
            ("endif", "keyword"),
            ("path", "function.call"),
            ("\"%}\"", "string"),
            ("{# off #}", "comment"),
        ] {
            has(&tokens, t, n);
        }
        let (masked, ..) = twig(text);
        assert!(masked.starts_with("<p>                    "), "{masked:?}");
        assert!(masked.contains("</p>") && masked.contains('é') && !masked.contains("endif"));
    }

    #[test]
    fn a_twig_tag_ends_after_its_brackets_and_verbatim_text_is_plain() {
        let tokens = named(twig, "{{ include('a', {b: {c: 1}}) }}<b>{% set x = {y: {z: 2}} %} {{ last }}");
        for (t, n) in [("c", "variable"), ("1", "number"), ("set", "keyword"), ("2", "number"), ("last", "variable")] {
            has(&tokens, t, n);
        }
        let (masked, ..) = twig("{{ {b: {c: 1}} }}<b>x</b>");
        assert_eq!(masked.trim_start(), "<b>x</b>");
        let raw = "{% verbatim %}{{ raw }}{% endverbatim %} {{ after }}";
        let tokens = named(twig, raw);
        assert!(!tokens.iter().any(|(t, _)| t == "raw") && twig(raw).0.contains("{{ raw }}"), "{tokens:?}");
        has(&tokens, "endverbatim", "keyword");
        has(&tokens, "after", "variable");
        // An open bracket does not take the rest of the file.
        has(&named(twig, "{{ f( }}<b>{{ next }}"), "next", "variable");
    }

    #[test]
    fn blade_directives_are_laravels_whatever_their_case() {
        for name in
            ["bool", "elsePushIf", "fonts", "hasStack", "includeIsolated", "unset", "endForeach", "IF", "context"]
        {
            let tokens = named(blade, &format!("<p>@{name}($a, 'b')</p>"));
            has(&tokens, &format!("@{name}"), "keyword");
            has(&tokens, "$a", "variable");
        }
        let text = "{\"@context\": \"https://schema.org\"} @string($a) @comments($a) @elseenv($a) @@bool($a) @Verbatim";
        assert_eq!(named(blade, text), []);
    }

    #[test]
    fn blade_directives_echoes_and_php() {
        let text = "@extends('app')\n<a @click=\"x\" href=\"mailto:a@if.com\">{{ $user->name }}</a>\n\
            @if (count($a) > (1))\n{!! $html !!}{{-- no --}}\n@endif\n@php $n = new Foo(1); // c\n@endphp @{{ raw }}";
        let tokens = named(blade, text);
        for (t, n) in [
            ("@extends", "keyword"),
            ("'app'", "string"),
            ("$user", "variable"),
            ("name", "property"),
            ("@if", "keyword"),
            ("count", "function.call"),
            ("{{-- no --}}", "comment"),
            ("@endif", "keyword"),
            ("new", "keyword"),
            ("Foo", "type"),
            ("// c", "comment"),
        ] {
            has(&tokens, t, n);
        }
        let (masked, ..) = blade(text);
        assert!(masked.contains("@click=\"x\"") && masked.contains("a@if.com"), "HTML stays: {masked}");
        assert!(masked.contains("@{{ raw }}"), "an escaped echo is text");
        assert!(!masked.contains("count"));
    }

    #[test]
    fn t4_blocks_and_directives() {
        let text = "<#@ output extension=\".cs\" #>\nclass <#= name #> {\n<# foreach (var x in \"#>\") { #>\n}";
        let tokens = named(t4, text);
        for (t, n) in [
            ("output", "keyword"),
            ("extension", "property"),
            ("\".cs\"", "string"),
            ("name", "variable"),
            ("foreach", "keyword"),
            ("\"#>\"", "string"),
        ] {
            has(&tokens, t, n);
        }
        assert!(t4(text).0.contains("class "), "the text between the blocks stays plain");
    }

    #[test]
    fn shaders_switch_to_hlsl_in_program_blocks() {
        let text = "Shader \"A/B\" {\n  _C (\"C\", Color) = (1,1,1,1)\n  ZWrite On\n  HLSLPROGRAM\n  #pragma vertex V // note\n\
            float4x4 m; Texture2D t;\n  float4 V(float3 p : POSITION) : SV_Target { return mul(m, p); }\n  ENDHLSL\n}\n";
        let tokens = named(shaderlab, text);
        for (t, n) in [
            ("Shader", "keyword"),
            ("Color", "type"),
            ("ZWrite", "keyword"),
            ("On", "constant.builtin"),
            ("HLSLPROGRAM", "keyword"),
            ("#pragma vertex V", "preproc"),
            ("// note", "comment"),
            ("float4x4", "type"),
            ("Texture2D", "type"),
            ("POSITION", "constant.builtin"),
            ("SV_Target", "constant.builtin"),
            ("return", "keyword"),
            ("mul", "function.call"),
            ("ENDHLSL", "keyword"),
        ] {
            has(&tokens, t, n);
        }
        assert!(!hlsl_type("float5") && !hlsl_type("floating") && hlsl_type("half3x3"));
    }

    #[test]
    fn unity_documents_keep_their_yaml() {
        let text = "%YAML 1.1\r\n--- !u!1 &6 stripped\r\nGameObject:\r\n  m_Name: A\r\n";
        let tokens = named(unity_yaml, text);
        for (t, n) in [("%YAML 1.1", "preproc"), ("!u!1", "type"), ("&6", "label"), ("stripped", "keyword")] {
            has(&tokens, t, n);
        }
        assert!(unity_yaml(text).0.contains("GameObject:\r\n  m_Name: A"));
    }

    #[test]
    fn unfinished_constructs_reach_the_end_without_panicking() {
        for text in ["{{ a", "{%", "{#", "@if (", "@php é", "<#= \"é", "{!!", "HLSLPROGRAM é /*", "--- !u!", "\"", "#"]
        {
            for split in [twig as Split, blade, t4, hlsl, shaderlab, unity_yaml] {
                named(split, text);
            }
        }
    }

    #[test]
    fn http_requests_and_their_scripts() {
        let text = "@host = x.y\n### Next {{n}}\n# @name a\n< {%\nconst p = `/x`; // done\n%}\n\
            POST https://{{host}}/a HTTP/1.1\n    ?q=1&\n    r=2\nContent-Type: application/json\n// off\n\n\
            {\"id\": \"{{id}}\", \"n\": -1.5, \"ok\": true}\n\
            > {% client.test(\"%}\n> {% /* open\n### Last\nPROPFIND /b\n\ntext \"a\": 1\nrun #a\n###\nrun #a\n";
        let tokens = named(http, text);
        for (t, n) in [
            ("@host", "variable.special"),
            ("x.y", "string"),
            ("### Next {{n}}", "title"),
            ("# @name a", "comment"),
            ("const", "keyword"),
            ("`/x`", "string"),
            ("// done", "comment"),
            ("POST", "keyword"),
            ("{{host}}", "variable.special"),
            ("HTTP/1.1", "keyword"),
            ("?q=1&", "link_uri"),
            ("r=2", "link_uri"),
            ("Content-Type", "property"),
            ("application/json", "string"),
            ("// off", "comment"),
            ("\"id\"", "property"),
            ("{{id}}", "variable.special"),
            ("-1.5", "number"),
            ("true", "constant.builtin"),
            ("test", "function.method"),
            ("/* open", "comment"),
            ("### Last", "title"),
            ("PROPFIND", "keyword"),
            ("/b", "link_uri"),
            ("run", "keyword"),
            ("#a", "link_uri"),
        ] {
            has(&tokens, t, n);
        }
        // Neither JSON in a plain body nor `run` in it.
        assert!(!tokens.iter().any(|(t, _)| t == "\"a\"" || t == "1"), "{tokens:?}");
        assert_eq!(tokens.iter().filter(|(t, _)| t == "run").count(), 1);
    }

    #[test]
    fn unfinished_http_files_are_read() {
        for text in
            ["", "\n", "< {%", "> {%\r\n", "{{", "GET", "GET {{", "GET /é\n\n{\"é", "###", "@a=", "<", "POST /\nA:"]
        {
            named(http, text);
        }
    }
}
