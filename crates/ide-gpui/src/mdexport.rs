//! Tools › Export Markdown File to HTML…: the rendered file as one page in the theme's colours. Local images are put
//! into it, links to other files lead there from the page's folder. The page runs no scripts; formulas and diagrams,
//! which the IDE does not draw, stay as their source.

use crate::theme;
use base64::Engine as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::*;
use markdown::mdast::{AlignKind, Node};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

actions!(markdown_export, [ExportMarkdown]);

/// Whether the action applies to `path`: MDX is a language of its own.
pub fn applies(path: &Path) -> bool {
    let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    ide_core::host_path::is_absolute_anywhere(path)
        && matches!(extension.as_deref(), Some("md" | "markdown" | "mdown" | "mkd"))
}

/// The colours of a page, taken while the theme is at hand.
#[derive(Clone)]
pub struct Look {
    palette: theme::Palette,
    code: Arc<HighlightTheme>,
    font: String,
}

impl Look {
    pub fn now(cx: &App) -> Self {
        Self {
            palette: *theme::palette(cx),
            code: cx.theme().highlight_theme.clone(),
            font: theme::code_font().0.to_string(),
        }
    }
}

pub struct Exported {
    pub html: String,
    /// Images that could not be read, as the file names them.
    pub missing: Vec<String>,
}

fn escaped(s: &str) -> String {
    crate::exporthtml::escaped(s)
}

/// The page for `text` of the Markdown file `file`, to be saved as `page`. Reads the images of the file.
pub fn export(text: &str, file: &Path, page: &Path, look: &Look) -> Exported {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.frontmatter = true;
    let tree = markdown::to_mdast(text, &options)
        .unwrap_or_else(|_| Node::Root(markdown::mdast::Root { children: Vec::new(), position: None }));
    let mut out = Render::new(file, page, look);
    out.collect(&tree);
    out.nodes(tree.children().map_or(&[], Vec::as_slice), false);
    out.footnotes();
    let title = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let html = format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n\
         <style>\n{}</style>\n</head>\n<body>\n<main>\n{}</main>\n</body>\n</html>\n",
        escaped(&title),
        style(look),
        out.html,
    );
    Exported { html, missing: out.missing.into_iter().collect() }
}

fn style(look: &Look) -> String {
    let p = &look.palette;
    let css = crate::exporthtml::css;
    format!(
        "body {{ margin: 0; background: {bg}; color: {fg}; font: 15px/1.6 system-ui, sans-serif; \
         -webkit-print-color-adjust: exact; print-color-adjust: exact; }}\n\
         main {{ box-sizing: border-box; max-width: 980px; margin: 0 auto; padding: 24px 32px; }}\n\
         main > :first-child {{ margin-top: 0; }}\n\
         h1, h2 {{ padding-bottom: 0.2em; border-bottom: 1px solid {border}; }}\n\
         a {{ color: {accent}; }}\n\
         img {{ max-width: 100%; }}\nimg[width] {{ height: auto; }}\n\
         code {{ font-family: {font}, ui-monospace, monospace; font-size: 0.9em; }}\n\
         :not(pre) > code {{ padding: 0.1em 0.3em; border-radius: 4px; background: {raised}; }}\n\
         pre {{ padding: 12px; overflow: auto; border: 1px solid {border}; border-radius: 6px; background: {raised}; }}\n\
         blockquote {{ margin-left: 0; padding-left: 1em; border-left: 3px solid {border}; color: {muted}; }}\n\
         table {{ border-collapse: collapse; }}\nth, td {{ padding: 4px 10px; border: 1px solid {border}; }}\n\
         hr {{ border: 0; border-top: 1px solid {border}; }}\n\
         details {{ margin: 0 0 1em; padding: 10px 14px; border: 1px solid {border}; border-radius: 6px; }}\n\
         summary {{ font-weight: 600; }}\n\
         li.task {{ list-style: none; }}\nli.task > input {{ margin: 0 0.5em 0 -1.4em; }}\n\
         .footnotes {{ margin-top: 2em; border-top: 1px solid {border}; font-size: 0.9em; }}\n",
        bg = css(p.island),
        fg = css(p.fg),
        muted = css(p.fg_muted),
        border = css(p.border_popup),
        raised = css(p.elev),
        accent = css(p.accent),
        // The name must not end the style element.
        font = format_args!("'{}'", look.font.replace(['\'', '\\', '<'], "")),
    )
}

struct Render<'a> {
    file: &'a Path,
    page: &'a Path,
    look: &'a Look,
    html: String,
    missing: BTreeSet<String>,
    /// Link targets by the identifier of their definition.
    definitions: HashMap<String, (String, Option<String>)>,
    notes: HashMap<String, Vec<Node>>,
    /// Footnotes in the order they are first referred to.
    cited: Vec<String>,
    /// The anchors of the headings to come.
    headings: VecDeque<String>,
    slugs: HashMap<String, usize>,
    /// The anchors of all headings.
    anchors: HashSet<String>,
    /// Elements of the file's own HTML without their end tag yet.
    open: Vec<String>,
    /// The element whose content is dropped until its end tag.
    skipping: Option<String>,
}

impl<'a> Render<'a> {
    fn new(file: &'a Path, page: &'a Path, look: &'a Look) -> Self {
        Self {
            file,
            page,
            look,
            html: String::new(),
            missing: BTreeSet::new(),
            definitions: HashMap::new(),
            notes: HashMap::new(),
            cited: Vec::new(),
            headings: VecDeque::new(),
            slugs: HashMap::new(),
            anchors: HashSet::new(),
            open: Vec::new(),
            skipping: None,
        }
    }

    fn collect(&mut self, node: &Node) {
        match node {
            Node::Definition(d) => {
                self.definitions.entry(d.identifier.clone()).or_insert((d.url.clone(), d.title.clone()));
            }
            Node::FootnoteDefinition(d) => {
                self.notes.entry(d.identifier.clone()).or_insert_with(|| d.children.clone());
            }
            Node::Heading(_) => {
                let id = ide_language::heading_anchor(&mut self.slugs, &node.to_string());
                self.anchors.insert(id.clone());
                self.headings.push_back(id);
            }
            _ => {}
        }
        node.children().into_iter().flatten().for_each(|child| self.collect(child));
    }

    fn wrap(&mut self, tag: &str, attributes: &str, children: &[Node], tight: bool) {
        let outer = self.open.len();
        let _ = write!(self.html, "<{tag}{attributes}>");
        self.nodes(children, tight);
        self.close(outer);
        let _ = write!(self.html, "</{tag}>");
    }

    /// Ends the elements of the file's own HTML above the first `keep`.
    fn close(&mut self, keep: usize) {
        while self.open.len() > keep {
            let tag = self.open.pop().unwrap_or_default();
            let _ = write!(self.html, "</{tag}>");
        }
    }

    fn block(&mut self, tag: &str, attributes: &str, children: &[Node]) {
        let outer = std::mem::take(&mut self.open);
        self.wrap(tag, attributes, children, false);
        self.open = outer;
        self.html.push('\n');
    }

    /// `tight`: the paragraphs are items of a list without blank lines, which are drawn without a paragraph's space.
    fn nodes(&mut self, nodes: &[Node], tight: bool) {
        nodes.iter().for_each(|node| self.node(node, tight));
    }

    fn node(&mut self, node: &Node, tight: bool) {
        if self.skipping.is_some() && !matches!(node, Node::Html(_) | Node::Paragraph(_)) {
            return;
        }
        match node {
            Node::Paragraph(p) if tight => self.nodes(&p.children, false),
            Node::Paragraph(p) => self.block("p", "", &p.children),
            Node::Heading(h) => {
                let id = self.headings.pop_front().unwrap_or_default();
                self.block(&format!("h{}", h.depth.clamp(1, 6)), &format!(" id=\"{}\"", escaped(&id)), &h.children);
            }
            Node::Blockquote(b) => self.block("blockquote", "", &b.children),
            Node::ThematicBreak(_) => self.html.push_str("<hr>\n"),
            Node::List(list) => {
                let start = list.start.filter(|n| *n != 1).map(|n| format!(" start=\"{n}\"")).unwrap_or_default();
                let tag = if list.ordered { "ol" } else { "ul" };
                let _ = writeln!(self.html, "<{tag}{start}>");
                for item in &list.children {
                    let Node::ListItem(item) = item else { continue };
                    let checked = match item.checked {
                        Some(true) => "<li class=\"task\"><input type=\"checkbox\" checked disabled>",
                        Some(false) => "<li class=\"task\"><input type=\"checkbox\" disabled>",
                        None => "<li>",
                    };
                    self.html.push_str(checked);
                    self.nodes(&item.children, !list.spread && !item.spread);
                    self.html.push_str("</li>\n");
                }
                let _ = writeln!(self.html, "</{tag}>");
            }
            Node::Table(table) => {
                self.html.push_str("<table>\n");
                for (i, row) in table.children.iter().enumerate() {
                    self.html.push_str("<tr>");
                    for (column, cell) in row.children().into_iter().flatten().enumerate() {
                        let align = match table.align.get(column) {
                            Some(AlignKind::Left) => " style=\"text-align: left\"",
                            Some(AlignKind::Right) => " style=\"text-align: right\"",
                            Some(AlignKind::Center) => " style=\"text-align: center\"",
                            _ => "",
                        };
                        let children = cell.children().map_or(&[][..], Vec::as_slice);
                        self.wrap(if i == 0 { "th" } else { "td" }, align, children, false);
                    }
                    self.html.push_str("</tr>\n");
                }
                self.html.push_str("</table>\n");
            }
            Node::Code(code) => {
                self.html.push_str("<pre><code>");
                match code.lang.as_deref() {
                    Some(lang) => self.coloured(lang, &code.value),
                    None => self.html.push_str(&escaped(&code.value)),
                }
                self.html.push_str("</code></pre>\n");
            }
            Node::Math(math) => {
                let _ = writeln!(self.html, "<pre><code>{}</code></pre>", escaped(&math.value));
            }
            Node::Html(html) => self.own_html(&html.value),
            Node::Text(text) => self.html.push_str(&escaped(&text.value)),
            Node::InlineCode(code) => {
                let _ = write!(self.html, "<code>{}</code>", escaped(&code.value));
            }
            Node::InlineMath(math) => {
                let _ = write!(self.html, "<code>{}</code>", escaped(&math.value));
            }
            Node::Break(_) => self.html.push_str("<br>\n"),
            Node::Emphasis(e) => self.wrap("em", "", &e.children, false),
            Node::Strong(s) => self.wrap("strong", "", &s.children, false),
            Node::Delete(d) => self.wrap("del", "", &d.children, false),
            Node::Link(link) => self.link(&link.url, link.title.as_deref(), &link.children),
            Node::LinkReference(link) => {
                let (url, title) = self.definitions.get(&link.identifier).cloned().unwrap_or_default();
                self.link(&url, title.as_deref(), &link.children);
            }
            Node::Image(i) => self.image(&i.url, &i.alt, i.title.as_deref(), ""),
            Node::ImageReference(i) => {
                let (url, title) = self.definitions.get(&i.identifier).cloned().unwrap_or_default();
                self.image(&url, &i.alt, title.as_deref(), "");
            }
            Node::FootnoteReference(note) if self.notes.contains_key(&note.identifier) => {
                let at = self.cited.iter().position(|id| *id == note.identifier).unwrap_or_else(|| {
                    self.cited.push(note.identifier.clone());
                    self.cited.len() - 1
                });
                let _ = write!(self.html, "<sup><a href=\"#footnote-{0}\">{0}</a></sup>", at + 1);
            }
            _ => {}
        }
    }

    fn footnotes(&mut self) {
        self.close(0);
        if self.cited.is_empty() {
            return;
        }
        self.html.push_str("<section class=\"footnotes\">\n<ol>\n");
        // A note can cite others.
        let mut at = 0;
        while let Some(id) = self.cited.get(at).cloned() {
            at += 1;
            let _ = write!(self.html, "<li id=\"footnote-{at}\">");
            let note = self.notes.get(&id).cloned().unwrap_or_default();
            self.nodes(&note, note.len() == 1);
            self.html.push_str("</li>\n");
        }
        self.html.push_str("</ol>\n</section>\n");
    }

    fn coloured(&mut self, lang: &str, code: &str) {
        let lines: Vec<String> = code.split('\n').map(str::to_owned).collect();
        let styles = crate::syntax::line_styles_in(lang, &lines, &self.look.code);
        for (i, (line, styles)) in lines.iter().zip(styles).enumerate() {
            if i > 0 {
                self.html.push('\n');
            }
            let mut at = 0;
            for (range, style) in styles {
                let range = range.start.max(at)..range.end;
                let Some(part) = line.get(range.clone()).filter(|p| !p.is_empty()) else { continue };
                self.html.push_str(&escaped(&line[at..range.start]));
                match crate::exporthtml::declarations(&style) {
                    css if css.is_empty() => self.html.push_str(&escaped(part)),
                    css => drop(write!(self.html, "<span style=\"{css}\">{}</span>", escaped(part))),
                }
                at = range.end;
            }
            self.html.push_str(&escaped(&line[at..]));
        }
    }

    fn link(&mut self, url: &str, title: Option<&str>, children: &[Node]) {
        let mut attributes = self.address(url).map(|to| format!(" href=\"{}\"", escaped(&to))).unwrap_or_default();
        attributes.extend(title.map(|t| format!(" title=\"{}\"", escaped(t))));
        self.wrap("a", &attributes, children, false);
    }

    fn image(&mut self, url: &str, alt: &str, title: Option<&str>, rest: &str) {
        let source = match target(url) {
            Target::Data(url) | Target::Web(url) => Some(url),
            Target::File { path, .. } => {
                let path = resolve(self.file, &path);
                let read = image_type(&path).and_then(|kind| Some((kind, std::fs::read(&path).ok()?)));
                read.map(|(kind, bytes)| {
                    format!("data:{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
                })
                .or_else(|| {
                    self.missing.insert(url.to_owned());
                    self.address(url)
                })
            }
            _ => None,
        };
        let mut attributes = source.map(|s| format!(" src=\"{}\"", escaped(&s))).unwrap_or_default();
        let _ = write!(attributes, " alt=\"{}\"", escaped(alt));
        attributes.extend(title.map(|t| format!(" title=\"{}\"", escaped(t))));
        let _ = write!(self.html, "<img{attributes}{rest}>");
    }

    /// `url` of the file as the page has to write it; `None` for one that may not be followed.
    fn address(&self, url: &str) -> Option<String> {
        match target(url) {
            Target::Web(url) => Some(url),
            // The page's headings have the anchors GitHub gives them.
            Target::Anchor(id) => {
                let id = decoded(&id);
                let lower = id.to_lowercase();
                let to = if !self.anchors.contains(&id) && self.anchors.contains(&lower) { lower } else { id };
                Some(format!("#{}", encoded(&to)))
            }
            Target::File { path, rest } => {
                let there = resolve(self.file, &path);
                if there == plain(self.file) && rest.starts_with('#') {
                    return self.address(&rest);
                }
                Some(from_page(self.page, &there) + &rest)
            }
            Target::Data(_) | Target::None => None,
        }
    }

    /// The file's own HTML: text and the tags and attributes that only shape it.
    fn own_html(&mut self, source: &str) {
        let mut rest = source;
        while let Some(at) = rest.find('<') {
            let (text, tag) = rest.split_at(at);
            self.own_text(text);
            if let Some(comment) = tag.strip_prefix("<!--") {
                rest = comment.split_once("-->").map_or("", |(_, after)| after);
                continue;
            }
            let Some((parsed, after)) = tag_at(tag) else {
                self.own_text("<");
                rest = &tag[1..];
                continue;
            };
            rest = after;
            self.own_tag(parsed);
        }
        self.own_text(rest);
    }

    fn own_text(&mut self, text: &str) {
        if self.skipping.is_none() {
            // Entities stay what they are.
            self.html.push_str(&text.replace('<', "&lt;").replace('>', "&gt;"));
        }
    }

    fn own_tag(&mut self, tag: Tag) {
        if let Some(skipped) = &self.skipping {
            if tag.end && *skipped == tag.name {
                self.skipping = None;
            }
            return;
        }
        let name = tag.name.as_str();
        if tag.end {
            if let Some(at) = self.open.iter().rposition(|open| open == name) {
                self.close(at);
            }
            return;
        }
        if HIDDEN.contains(&name) {
            self.skipping = Some(tag.name);
            return;
        }
        if name != "img" && !SHAPES.contains(&name) && !EMPTY.contains(&name) {
            return;
        }
        let mut attributes = String::new();
        for (key, value) in &tag.attributes {
            let value = match key.as_str() {
                "href" if name == "a" => self.address(value),
                "id" | "name" | "width" | "height" | "align" | "colspan" | "rowspan" | "open" | "start" => {
                    Some(value.clone())
                }
                "title" if name != "img" => Some(value.clone()),
                _ => None,
            };
            attributes.extend(value.map(|v| format!(" {key}=\"{}\"", escaped(&v))));
        }
        if name == "img" {
            let of = |key: &str| tag.attributes.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
            return self.image(
                &of("src").unwrap_or_default(),
                &of("alt").unwrap_or_default(),
                of("title").as_deref(),
                &attributes,
            );
        }
        let _ = write!(self.html, "<{name}{attributes}>");
        if !EMPTY.contains(&name) {
            self.open.push(tag.name);
        }
    }
}

/// Elements without content of their own.
const EMPTY: &[&str] = &["br", "hr", "wbr"];
/// Elements dropped with all they hold.
const HIDDEN: &[&str] = &["script", "style", "iframe", "object", "svg", "math", "template", "noscript", "title"];
const SHAPES: &[&str] = &[
    "a",
    "abbr",
    "b",
    "blockquote",
    "center",
    "code",
    "dd",
    "del",
    "details",
    "div",
    "dl",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "i",
    "ins",
    "kbd",
    "li",
    "mark",
    "ol",
    "p",
    "picture",
    "pre",
    "q",
    "s",
    "samp",
    "small",
    "span",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
];

struct Tag {
    name: String,
    end: bool,
    attributes: Vec<(String, String)>,
}

/// The tag `source` starts with, and what follows it.
fn tag_at(source: &str) -> Option<(Tag, &str)> {
    let end = source.starts_with("</");
    let mut rest = &source[if end { 2 } else { 1 }..];
    let len = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(rest.len());
    if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut tag = Tag { name: rest[..len].to_ascii_lowercase(), end, attributes: Vec::new() };
    rest = &rest[len..];
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if let Some(after) = rest.strip_prefix('>') {
            return Some((tag, after));
        }
        let len = rest.find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/')).unwrap_or(rest.len());
        if len == 0 && !rest.starts_with('=') {
            return None;
        }
        let key = rest[..len].to_ascii_lowercase();
        rest = rest[len..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            (value, rest) = match after.chars().next()? {
                quote @ ('"' | '\'') => after[1..].split_once(quote)?,
                _ => after.split_at(after.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(after.len())),
            };
        }
        tag.attributes.push((key, unescaped(value)));
    }
}

/// The value of an attribute, with the entities an address may hide its form in.
fn unescaped(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let len = rest.find(|c: char| c != '&' && c != '#' && !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        let name = &rest[1..len];
        let known = match name.strip_prefix('#') {
            Some(number) => {
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.parse().ok(),
                };
                code.and_then(char::from_u32)
            }
            None => match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "colon" => Some(':'),
                "sol" => Some('/'),
                "bsol" => Some('\\'),
                "Tab" => Some('\t'),
                "NewLine" => Some('\n'),
                _ => None,
            },
        };
        match known {
            Some(c) => {
                out.push(c);
                rest = rest[len..].strip_prefix(';').unwrap_or(&rest[len..]);
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[derive(Debug, PartialEq)]
enum Target {
    Web(String),
    Data(String),
    Anchor(String),
    /// A path, and the query and anchor after it.
    File {
        path: String,
        rest: String,
    },
    None,
}

/// What an address in the file leads to, read as a browser reads it.
fn target(url: &str) -> Target {
    // Control characters could hide `//` from the checks.
    let url: String = url.chars().filter(|c| !c.is_control()).collect();
    let url = url.trim();
    if let Some(anchor) = url.strip_prefix('#') {
        return Target::Anchor(anchor.to_owned());
    }
    let slashed = url.replace('\\', "/");
    // `//host/…` names a site, not a network share.
    if let Some(host) = slashed.strip_prefix("//") {
        let named = host.starts_with(|c: char| c.is_ascii_alphanumeric());
        return if named { Target::Web(format!("https://{host}")) } else { Target::None };
    }
    let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).filter(|s| {
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    match scheme.as_deref() {
        Some("http" | "https" | "mailto" | "tel") => return Target::Web(url.to_owned()),
        Some("data") if url[5..].trim_start().to_ascii_lowercase().starts_with("image/") => {
            return Target::Data(url.to_owned());
        }
        // A drive of Windows is no scheme.
        Some(s) if s.len() > 1 => return Target::None,
        _ => {}
    }
    let end = slashed.find(['?', '#']).unwrap_or(slashed.len());
    let path = decoded(&slashed[..end]).replace('\\', "/");
    if path.is_empty() || path.starts_with("//") || path.contains('\0') {
        return Target::None;
    }
    Target::File { path, rest: slashed[end..].to_owned() }
}

/// A Windows path without the `\\?\` the system puts before it.
fn plain(path: &Path) -> PathBuf {
    dunce::simplified(path).to_path_buf()
}

fn resolve(file: &Path, path: &str) -> PathBuf {
    let base = plain(file.parent().unwrap_or(Path::new("")));
    let mut out = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The address of `there` in a page saved as `page`.
fn from_page(page: &Path, there: &Path) -> String {
    let same = |a: &Component, b: &Component| match (a, b) {
        // `C:` and `c:`.
        (Component::Prefix(a), Component::Prefix(b)) => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        _ => a == b,
    };
    let page = plain(page);
    let from: Vec<Component> = page.parent().unwrap_or(Path::new("")).components().collect();
    let to: Vec<Component> = there.components().collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| same(a, b)).count();
    let name = |c: &Component| encoded(&c.as_os_str().to_string_lossy());
    if shared == 0 {
        let path = there.to_string_lossy().replace('\\', "/");
        let path = encoded(&path).replace("%2F", "/").replacen("%3A", ":", 1);
        return if path.starts_with("//") { format!("file:{path}") } else { format!("file:///{path}") };
    }
    let mut parts = vec!["..".to_owned(); from.len() - shared];
    parts.extend(to[shared..].iter().map(name));
    if parts.is_empty() { "./".to_owned() } else { parts.join("/") }
}

fn encoded(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b if b.is_ascii_alphanumeric() || b"-._~!$'()*+,;=@".contains(&b) => out.push(b as char),
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn decoded(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = s.get(i + 1..i + 3).filter(|h| bytes[i] == b'%' && h.bytes().all(|b| b.is_ascii_hexdigit()));
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn image_type(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_string_lossy().to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn look() -> Look {
        Look { palette: theme::Palette::of(false), code: HighlightTheme::default_light(), font: "Mono".into() }
    }

    /// What is between `<main>` and `</main>`.
    fn body(page: &Exported) -> &str {
        page.html.split("<main>\n").nth(1).unwrap().split("</main>").next().unwrap()
    }

    fn exported(text: &str) -> String {
        body(&export(text, Path::new("/p/docs/guide.md"), Path::new("/p/docs/guide.html"), &look())).to_owned()
    }

    #[test]
    fn a_page_has_the_rendered_text() {
        for (text, html) in [
            ("---\na: 1\n---\n# A & *B*\n", "<h1 id=\"a--b\">A &amp; <em>B</em></h1>\n"),
            ("a\nb  \nc", "<p>a\nb<br>\nc</p>\n"),
            ("- one\n  - two\n", "<ul>\n<li>one<ul>\n<li>two</li>\n</ul>\n</li>\n</ul>\n"),
            ("3. a\n\n4. b\n", "<ol start=\"3\">\n<li><p>a</p>\n</li>\n<li><p>b</p>\n</li>\n</ol>\n"),
            ("- [x] a\n", "<ul>\n<li class=\"task\"><input type=\"checkbox\" checked disabled>a</li>\n</ul>\n"),
            (
                "| a | b |\n| - | -: |\n| `1` | ~~2~~ |\n",
                "<table>\n<tr><th>a</th><th style=\"text-align: right\">b</th></tr>\n\
                 <tr><td><code>1</code></td><td style=\"text-align: right\"><del>2</del></td></tr>\n</table>\n",
            ),
            ("> **q**\n\n***\n", "<blockquote><p><strong>q</strong></p>\n</blockquote>\n<hr>\n"),
            ("[a][x] [b]\n\n[x]: https://e.com 'T'\n", "<p><a href=\"https://e.com\" title=\"T\">a</a> [b]</p>\n"),
            ("```nosuch\na < b\n```\n\n    c\n", "<pre><code>a &lt; b</code></pre>\n<pre><code>c</code></pre>\n"),
            (
                "a[^n] b[^n]\n\n[^n]: note\n",
                "<p>a<sup><a href=\"#footnote-1\">1</a></sup> b<sup><a href=\"#footnote-1\">1</a></sup></p>\n\
                 <section class=\"footnotes\">\n<ol>\n<li id=\"footnote-1\">note</li>\n</ol>\n</section>\n",
            ),
            ("", ""),
        ] {
            assert_eq!(exported(text), html, "{text}");
        }
        let page = export("x", Path::new("/p/R&D.md"), Path::new("/p/x.html"), &look());
        assert!(page.html.starts_with("<!DOCTYPE html>") && page.html.contains("<title>R&amp;D.md</title>"));
    }

    #[test]
    fn code_has_the_colours_of_its_language() {
        let html = exported("```js\nconst a = \"<b>\";\n```\n");
        assert!(html.contains("<span style=\"color: #") && html.contains(">const</span>"), "{html}");
        assert!(html.contains("&quot;&lt;b&gt;&quot;"), "{html}");
    }

    #[test]
    fn the_files_own_html_keeps_its_shape_but_runs_nothing() {
        for (text, html) in [
            ("a <kbd>Ctrl</kbd><br/>b", "<p>a <kbd>Ctrl</kbd><br>b</p>\n"),
            ("a <b>*c*</b> <i>d", "<p>a <b><em>c</em></b> <i>d</i></p>\n"),
            (
                "<div align='center' onclick=\"x()\">\n\n# T\n\n</div>",
                "<div align=\"center\"><h1 id=\"t\">T</h1>\n</div>",
            ),
            ("<script>alert(1)</script>\n\nb", "<p>b</p>\n"),
            ("<style>p{}\n\nx</style>\n\nb", "<p>b</p>\n"),
            ("a <script>alert(1)</script> b", "<p>a  b</p>\n"),
            ("a <!-- c --> b &copy; <form>d</form>", "<p>a  b \u{a9} d</p>\n"),
            ("[x](javascript:alert(1))", "<p><a>x</a></p>\n"),
            ("<a href=\" java&#9;script:alert(1)\">x</a>", "<p><a>x</a></p>\n"),
            ("<a href=\"javascript&colon;alert(1)\" id=\"own\">x</a>", "<p><a id=\"own\">x</a></p>\n"),
        ] {
            assert_eq!(exported(text), html, "{text}");
        }
    }

    #[test]
    fn links_lead_to_the_same_places_from_the_pages_folder() {
        let text = "[a](other.md#part) [b](../a%20b.txt?x#y) [c](https://e.com/x?y#z) [d](mailto:a@e.com) [e](..) \
                    [f](//e.com/a) [g](\\\\\\\\e.com\\\\a)";
        let hrefs = |page: &str| {
            let html = export(text, Path::new("/p/docs/guide.md"), Path::new(page), &look()).html;
            html.split("href=\"").skip(1).map(|s| s.split('"').next().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let web = ["https://e.com/x?y#z", "mailto:a@e.com"];
        for (page, [a, b, e]) in [
            ("/p/docs/guide.html", ["other.md#part", "../a%20b.txt?x#y", ".."]),
            ("/p/out/deep/x.html", ["../../docs/other.md#part", "../../a%20b.txt?x#y", "../.."]),
            ("/p/x.html", ["docs/other.md#part", "a%20b.txt?x#y", "./"]),
        ] {
            assert_eq!(hrefs(page), [a, b, web[0], web[1], e, "https://e.com/a", "https://e.com/a"], "{page}");
        }
    }

    #[test]
    fn links_inside_the_file_lead_to_its_headings() {
        let html = exported(
            "[1](#Setup) [2](#%C3%BCber-uns) [3](guide.md#setup-1) [4](#Own)\n\n# Setup\n\n## \u{dc}ber uns\n\n# Setup\n",
        );
        for part in ["#setup\"", "#%C3%BCber-uns\"", "#setup-1\"", "#Own\"", "id=\"\u{fc}ber-uns\"", "id=\"setup-1\""] {
            assert!(html.contains(part), "{part}: {html}");
        }
    }

    #[test]
    fn no_address_reaches_a_network_share() {
        let parts = ["/", "/", "\\", "&#9;", "&#10;", "&#1;", " ", ".", "..", "evil", "%2F", "%5C", "file:", "?", "#"];
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed = seed * 48271 % 2147483647;
            seed as usize % n
        };
        for _ in 0..3000 {
            let url: String = (0..2 + next(6)).map(|_| parts[next(parts.len())]).collect();
            for page in ["/p/docs/guide.html", "/p/out/guide.html"] {
                let text = format!("<a href=\"{url}\"><img src=\"{url}\"></a>");
                let page = export(&text, Path::new("/p/docs/guide.md"), Path::new(page), &look());
                for written in body(&page).split(['"']).skip(1).step_by(2) {
                    let path = written.split(['?', '#']).next().unwrap().trim();
                    assert!(!path.contains("//") || path.starts_with("https://"), "{url:?}: {written}");
                    assert!(!path.contains('\\') && !path.starts_with("file:"), "{url:?}: {written}");
                }
            }
        }
    }

    #[test]
    fn local_images_go_into_the_page() {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("docs");
        std::fs::create_dir_all(docs.join("img")).unwrap();
        std::fs::write(docs.join("img/a b.png"), [1, 2, 3]).unwrap();
        let text = "![x](img/a%20b.png \"T\") <img src=\"img/a b.png\" width=20 onerror=\"x()\"> \
                    ![](https://e.com/d.svg) ![](img/gone.png) ![](secret.txt)";
        std::fs::write(docs.join("secret.txt"), "s").unwrap();
        let page = export(text, &docs.join("guide.md"), &dir.path().join("x.html"), &look());
        assert_eq!(
            body(&page),
            "<p><img src=\"data:image/png;base64,AQID\" alt=\"x\" title=\"T\"> \
             <img src=\"data:image/png;base64,AQID\" alt=\"\" width=\"20\"> <img src=\"https://e.com/d.svg\" alt=\"\"> \
             <img src=\"docs/img/gone.png\" alt=\"\"> <img src=\"docs/secret.txt\" alt=\"\"></p>\n"
        );
        assert_eq!(page.missing, ["img/gone.png", "secret.txt"]);
    }

    #[test]
    fn only_markdown_files_are_exported() {
        for (path, expected) in [
            ("/p/a.md", true),
            ("C:/p/a.md", true),
            ("/p/a.MARKDOWN", true),
            ("/p/a.mdx", false),
            ("/p/a.txt", false),
            ("a.md", false),
        ] {
            assert_eq!(applies(Path::new(path)), expected, "{path}");
        }
    }
}
