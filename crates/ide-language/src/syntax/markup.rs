//! A small reader of markup (XML, HTML, Vue, Svelte, Astro) for the edits that work on tags. It never fails:
//! text that is no tag stays text, and a tag without its `>` is marked incomplete.

use std::ops::Range;

/// What the reader has to know about a language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// Every tag has to be closed, `<a/>` closes itself, names are case-sensitive.
    Xml,
    /// Void elements, raw text in `<script>`, and a `/` that doesn't close `<div/>`.
    Html,
    /// The templates of Vue, Svelte and Astro files: HTML with components, where `<Foo/>` closes itself.
    Component,
}

impl Dialect {
    /// The dialect of an editor language id, `None` for languages that are no markup.
    pub fn of(language: &str) -> Option<Self> {
        match language {
            "xml" | "axaml" | "uxml" => Some(Self::Xml),
            "html" | "jsp" | "django-html" | "jinja-html" | "twig" | "freemarker" | "php" | "razor" | "blade"
            | "erb" => Some(Self::Html),
            "vue" | "svelte" | "astro" => Some(Self::Component),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Open,
    Close,
    /// `<a/>`.
    Empty,
    Text,
    Comment,
    Cdata,
    /// `<?…?>`, `<!…>`, `<%…%>` or a component file's front matter.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    pub range: Range<usize>,
    pub name: Range<usize>,
    /// The value with its quotes, when it has one.
    pub value: Option<Range<usize>>,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
    pub name: Range<usize>,
    pub attrs: Vec<Attr>,
    /// The tag, comment or section has its end.
    pub complete: bool,
    /// The element the token is in, as an index of `Doc::elements`.
    pub parent: Option<usize>,
}

/// An element, by the indices of its tags in `Doc::tokens`.
#[derive(Clone, Debug)]
pub struct Element {
    pub open: usize,
    pub close: Option<usize>,
    pub parent: Option<usize>,
}

pub struct Doc<'t> {
    pub text: &'t str,
    pub tokens: Vec<Token>,
    pub elements: Vec<Element>,
}

/// The HTML elements that have no closing tag.
pub fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_name(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '<' | '>' | '/' | '=' | '"' | '\'')
}

/// The end of `text` from `at` while `keep` holds.
fn skip(text: &str, at: usize, keep: impl Fn(char) -> bool) -> usize {
    text[at..].find(|c| !keep(c)).map_or(text.len(), |i| at + i)
}

/// The end of the `{…}` that starts at `at`, quotes and nested braces included.
fn braces(text: &str, at: usize) -> usize {
    let (mut depth, mut quote) = (0, None);
    for (i, c) in text[at..].char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '{') => depth += 1,
            (None, '}') => {
                depth -= 1;
                if depth == 0 {
                    return at + i + 1;
                }
            }
            _ => {}
        }
    }
    text.len()
}

/// The tag that starts at `at`, or `None` when that `<` is only a character.
fn tag(text: &str, at: usize, dialect: Dialect) -> Option<Token> {
    let rest = &text[at + 1..];
    let closing = rest.starts_with('/');
    let name_at = at + 1 + usize::from(closing);
    if !text[name_at..].starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | ':')) {
        return None;
    }
    let name = name_at..skip(text, name_at, is_name);
    let mut token = Token {
        kind: if closing { Kind::Close } else { Kind::Open },
        range: at..text.len(),
        name: name.clone(),
        attrs: Vec::new(),
        complete: false,
        parent: None,
    };
    let mut i = name.end;
    loop {
        i = skip(text, i, char::is_whitespace);
        let Some(c) = text[i..].chars().next() else { break };
        match c {
            '>' => {
                token.complete = true;
                i += 1;
                break;
            }
            '/' if text[i..].starts_with("/>") => {
                (token.kind, token.complete) = (if closing { Kind::Close } else { Kind::Empty }, true);
                i += 2;
                break;
            }
            // The next tag begins: this one was never finished.
            '<' => break,
            '{' if dialect == Dialect::Component => {
                let end = braces(text, i);
                token.attrs.push(Attr { range: i..end, name: i..end, value: None });
                i = end;
            }
            '/' | '=' | '"' | '\'' => i += 1,
            _ => {
                let name = i..skip(text, i, is_name);
                let mut attr = Attr { range: name.clone(), name, value: None };
                let equals = skip(text, attr.name.end, char::is_whitespace);
                i = attr.name.end;
                if text[equals..].starts_with('=') {
                    let from = skip(text, equals + 1, char::is_whitespace);
                    let to = match text[from..].chars().next() {
                        Some(q @ ('"' | '\'')) => text[from + 1..].find(q).map_or(text.len(), |n| from + n + 2),
                        Some('{') if dialect == Dialect::Component => braces(text, from),
                        _ => skip(text, from, |c| !c.is_whitespace() && !matches!(c, '<' | '>')),
                    };
                    if to > from {
                        attr.value = Some(from..to);
                    }
                    attr.range.end = to.max(equals + 1);
                    i = attr.range.end;
                }
                token.attrs.push(attr);
            }
        }
    }
    token.range.end = i;
    Some(token)
}

/// A comment, section or instruction at `at`: its end mark, or the end of the text.
fn other(text: &str, at: usize) -> Option<Token> {
    let rest = &text[at..];
    let (kind, open, close) = if rest.starts_with("<!--") {
        (Kind::Comment, 4, "-->")
    } else if rest.starts_with("<![CDATA[") {
        (Kind::Cdata, 9, "]]>")
    } else if rest.starts_with("<?") {
        (Kind::Other, 2, "?>")
    } else if rest.starts_with("<%") {
        (Kind::Other, 2, "%>")
    } else if rest.starts_with("<!") {
        (Kind::Other, 2, ">")
    } else {
        return None;
    };
    let end = if kind == Kind::Other && close == ">" { doctype(rest) } else { rest[open..].find(close) }
        .map(|i| at + open + i + close.len());
    Some(Token {
        kind,
        range: at..end.unwrap_or(text.len()),
        name: at..at,
        attrs: Vec::new(),
        complete: end.is_some(),
        parent: None,
    })
}

/// Where the `>` of a `<!DOCTYPE … [ … ]>` is, after its first two characters.
fn doctype(rest: &str) -> Option<usize> {
    let (mut inner, mut quote) = (0, None);
    rest[2..].char_indices().find_map(|(i, c)| {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[') => inner += 1,
            (None, ']') => inner -= 1,
            (None, '>') if inner <= 0 => return Some(i),
            _ => {}
        }
        None
    })
}

impl<'t> Doc<'t> {
    pub fn parse(text: &'t str, dialect: Dialect) -> Self {
        let mut doc = Doc { text, tokens: Vec::new(), elements: Vec::new() };
        // The open elements; `true` for an HTML `<div/>`, which may have a closing tag or not.
        let mut stack: Vec<(usize, bool)> = Vec::new();
        let mut at = 0;
        if dialect == Dialect::Component && text.starts_with("---") {
            let end = text[3..].find("\n---").map_or(text.len(), |i| i + 7);
            doc.push(Kind::Other, 0..end, None);
            at = end;
        }
        let mut from = at;
        while let Some(i) = text[at..].find('<') {
            let lt = at + i;
            let Some(mut token) = other(text, lt).or_else(|| tag(text, lt, dialect)) else {
                at = lt + 1;
                continue;
            };
            let parent = stack.last().map(|s| s.0);
            if from < lt {
                doc.push(Kind::Text, from..lt, parent);
            }
            token.parent = parent;
            at = token.range.end;
            let index = doc.tokens.len();
            let name = &text[token.name.clone()];
            let same = |a: &str| if dialect == Dialect::Html { a.eq_ignore_ascii_case(name) } else { a == name };
            match token.kind {
                Kind::Open | Kind::Empty => {
                    let void = match dialect {
                        Dialect::Xml => false,
                        Dialect::Html => is_void(&name.to_ascii_lowercase()),
                        Dialect::Component => is_void(name),
                    };
                    doc.elements.push(Element { open: index, close: None, parent });
                    let soft = token.kind == Kind::Empty;
                    let raw = !soft && dialect != Dialect::Xml && ["script", "style"].iter().any(|r| same(r));
                    if !void && (!soft || dialect == Dialect::Html) {
                        stack.push((doc.elements.len() - 1, soft));
                    }
                    if raw {
                        let close = format!("</{}", name.to_ascii_lowercase());
                        let lower = text[at..].to_ascii_lowercase();
                        let end = lower.find(&close).map_or(text.len(), |i| at + i);
                        doc.tokens.push(token);
                        if at < end {
                            doc.push(Kind::Other, at..end, stack.last().map(|s| s.0));
                        }
                        (at, from) = (end, end);
                        continue;
                    }
                }
                Kind::Close => {
                    let find = |soft: bool| {
                        stack.iter().rposition(|&(e, s)| {
                            s == soft && same(&text[doc.tokens[doc.elements[e].open].name.clone()])
                        })
                    };
                    if let Some(depth) = find(false).or_else(|| find(true)) {
                        let element = stack[depth].0;
                        doc.elements[element].close = Some(index);
                        token.parent = doc.elements[element].parent;
                        stack.truncate(depth);
                    }
                }
                _ => {}
            }
            doc.tokens.push(token);
            from = at;
        }
        if from < text.len() {
            doc.push(Kind::Text, from..text.len(), stack.last().map(|s| s.0));
        }
        doc
    }

    fn push(&mut self, kind: Kind, range: Range<usize>, parent: Option<usize>) {
        let name = range.start..range.start;
        self.tokens.push(Token { kind, range, name, attrs: Vec::new(), complete: true, parent });
    }

    /// The index of the token that has the character after `pos`, or before it when `before`.
    pub fn token_at(&self, pos: usize, before: bool) -> Option<usize> {
        let pos = if before { pos.checked_sub(1)? } else { pos };
        let i = self.tokens.partition_point(|t| t.range.end <= pos);
        self.tokens.get(i).filter(|t| t.range.start <= pos).map(|_| i)
    }

    pub fn open(&self, element: usize) -> &Token {
        &self.tokens[self.elements[element].open]
    }

    pub fn close(&self, element: usize) -> Option<&Token> {
        self.elements[element].close.map(|i| &self.tokens[i])
    }

    pub fn name(&self, element: usize) -> &'t str {
        &self.text[self.open(element).name.clone()]
    }

    /// The element whose tag `token` is.
    pub fn element_of_tag(&self, token: usize) -> Option<usize> {
        self.elements.iter().position(|e| e.open == token || e.close == Some(token))
    }

    /// The innermost element at `token`: the one it is a tag of, or the one it is in.
    pub fn element_at(&self, token: usize) -> Option<usize> {
        self.element_of_tag(token).or(self.tokens[token].parent)
    }

    /// The tokens directly in `element`, the opening tags of its child elements among them.
    pub fn children(&self, element: usize) -> impl Iterator<Item = usize> {
        (self.elements[element].open + 1..self.tokens.len()).filter(move |&i| {
            self.tokens[i].parent == Some(element)
                && (self.tokens[i].kind != Kind::Close || self.element_of_tag(i).is_none())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str, dialect: Dialect) -> Vec<Kind> {
        Doc::parse(text, dialect).tokens.iter().map(|t| t.kind).collect()
    }

    #[test]
    fn reads_tags_text_and_sections() {
        use Kind::*;
        assert_eq!(
            kinds("<?xml version=\"1.0\"?><a b='>'>x<!-- <c> --><![CDATA[<d>]]><e/></a>", Dialect::Xml),
            [Other, Open, Text, Comment, Cdata, Empty, Close]
        );
        assert_eq!(kinds("a < b && c > d", Dialect::Html), [Text]);
        assert_eq!(kinds("<script>if (a<b) {}</script>", Dialect::Html), [Open, Other, Close]);
        assert_eq!(kinds("<!DOCTYPE a [<!ENTITY b \"c\">]><a/>", Dialect::Xml), [Other, Empty]);
        assert_eq!(
            kinds("---\nconst a = 1 < 2;\n---\n<Foo on={() => a > 1}/>", Dialect::Component),
            [Other, Text, Empty]
        );
    }

    #[test]
    fn pairs_tags() {
        let doc = Doc::parse("<ul><li>a<li>b</ul><br><div/>x</div>", Dialect::Html);
        let closed: Vec<_> = (0..doc.elements.len()).map(|e| (doc.name(e), doc.close(e).is_some())).collect();
        assert_eq!(closed, [("ul", true), ("li", false), ("li", false), ("br", false), ("div", true)]);
        // The closing tag belongs to the open element of that name, not to `<div/>`.
        let doc = Doc::parse("<div><div/>x</div>", Dialect::Html);
        assert!(doc.close(0).is_some() && doc.close(1).is_none());
    }

    #[test]
    fn an_unfinished_tag_ends_at_the_next_one() {
        let doc = Doc::parse("<a b=\"1\" <c/></a>", Dialect::Xml);
        assert!(!doc.tokens[0].complete);
        assert_eq!(&doc.text[doc.tokens[1].range.clone()], "<c/>");
    }
}
