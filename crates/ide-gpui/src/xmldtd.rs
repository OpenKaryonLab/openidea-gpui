//! Generate DTD from XML File: a document type declaration that describes the elements and attributes of the file in the
//! editor, put at its top.

use crate::editor::DocView;
use gpui_kit::*;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::collections::HashSet;

actions!(xml, [GenerateDtd]);

/// Values by name, in the order they were first seen.
type Ordered<T> = Vec<(String, T)>;

fn entry<'a, T: Default>(list: &'a mut Ordered<T>, name: &str) -> &'a mut T {
    let at = list.iter().position(|(n, _)| n == name).unwrap_or_else(|| {
        list.push((name.to_owned(), T::default()));
        list.len() - 1
    });
    &mut list[at].1
}

#[derive(Default)]
struct Child {
    /// How many of the elements have it.
    present: usize,
    /// An element has several in a row.
    repeated: bool,
}

/// How the elements of one name are used.
#[derive(Default)]
struct Use {
    count: usize,
    /// Something other than elements and white space between them.
    text: bool,
    /// Anything at all between the tags: `EMPTY` allows not even a comment.
    content: bool,
    children: Ordered<Child>,
    /// For each child, the names that come right after it.
    followers: Ordered<Vec<String>>,
    /// Children of one name are apart, with others in between.
    scattered: bool,
    attributes: Ordered<usize>,
}

/// An element whose end is still to come.
struct Open {
    name: String,
    seen: HashSet<String>,
    previous: Option<String>,
}

fn name_of(tag: &BytesStart) -> String {
    tag.name().as_ref().to_owned()
}

fn begin(uses: &mut Ordered<Use>, stack: &mut Vec<Open>, tag: &BytesStart) -> Option<()> {
    let name = name_of(tag);
    if let Some(parent) = stack.last_mut() {
        let used = entry(uses, &parent.name);
        used.content = true;
        let again = parent.previous.as_ref() == Some(&name);
        let child = entry(&mut used.children, &name);
        if again {
            child.repeated = true;
        } else if parent.seen.contains(&name) {
            used.scattered = true;
        } else {
            child.present += 1;
        }
        if let Some(previous) = parent.previous.replace(name.clone()).filter(|_| !again) {
            let after = entry(&mut used.followers, &previous);
            if !after.contains(&name) {
                after.push(name.clone());
            }
        }
        parent.seen.insert(name.clone());
    }
    let used = entry(uses, &name);
    used.count += 1;
    for attribute in tag.attributes() {
        *entry(&mut used.attributes, attribute.ok()?.key.as_ref()) += 1;
    }
    stack.push(Open { name, seen: HashSet::new(), previous: None });
    Some(())
}

/// The elements of a well-formed document by name, the root first.
fn collect(source: &str) -> Option<Ordered<Use>> {
    let mut reader = Reader::from_str(source);
    let (mut uses, mut stack) = (Ordered::<Use>::new(), Vec::<Open>::new());
    loop {
        let event = reader.read_event().ok()?;
        let text = match &event {
            Event::Start(tag) => {
                begin(&mut uses, &mut stack, tag)?;
                continue;
            }
            Event::Empty(tag) => {
                begin(&mut uses, &mut stack, tag)?;
                stack.pop();
                continue;
            }
            Event::End(_) => {
                stack.pop();
                continue;
            }
            Event::Eof => break,
            Event::CData(_) | Event::GeneralRef(_) => true,
            Event::Text(text) => text.contains(|c| !matches!(c, ' ' | '\t' | '\r' | '\n')),
            _ => false,
        };
        if let Some(open) = stack.last() {
            let used = entry(&mut uses, &open.name);
            used.content = true;
            used.text |= text;
        }
    }
    Some(uses)
}

/// The child names in an order every element of the document follows; none when there is no such order.
fn common_order(used: &Use) -> Option<Vec<&str>> {
    if used.scattered {
        return None;
    }
    let after = |name: &str| used.followers.iter().find(|(n, _)| n == name).map_or(&[][..], |(_, next)| next);
    let mut before: Vec<(&str, usize)> = used
        .children
        .iter()
        .map(|(name, _)| (name.as_str(), used.followers.iter().filter(|(_, next)| next.contains(name)).count()))
        .collect();
    let mut order: Vec<&str> = before.iter().filter(|(_, n)| *n == 0).map(|(name, _)| *name).collect();
    let mut at = 0;
    while at < order.len() {
        for next in after(order[at]) {
            let left = before.iter_mut().find(|(name, _)| name == next)?;
            left.1 -= 1;
            if left.1 == 0 {
                order.push(left.0);
            }
        }
        at += 1;
    }
    (order.len() == used.children.len()).then_some(order)
}

fn content_model(used: &Use) -> String {
    let names: Vec<&str> = used.children.iter().map(|(name, _)| name.as_str()).collect();
    if names.is_empty() {
        return if used.content { "(#PCDATA)" } else { "EMPTY" }.to_owned();
    }
    if used.text {
        return format!("(#PCDATA | {})*", names.join(" | "));
    }
    let Some(order) = common_order(used) else { return format!("({})*", names.join(" | ")) };
    let particle = |name: &str| {
        let child = used.children.iter().find(|(n, _)| n == name).map(|(_, child)| child);
        let suffix = match child.map(|c| (c.present < used.count, c.repeated)) {
            Some((true, true)) => "*",
            Some((true, false)) => "?",
            Some((false, true)) => "+",
            _ => "",
        };
        format!("{name}{suffix}")
    };
    format!("({})", order.into_iter().map(particle).collect::<Vec<_>>().join(", "))
}

fn document_type(uses: &Ordered<Use>, indent: &str) -> Option<String> {
    let mut lines = vec![format!("<!DOCTYPE {} [", uses.first()?.0)];
    for (element, used) in uses {
        lines.push(format!("{indent}<!ELEMENT {element} {}>", content_model(used)));
        let attributes: Vec<String> = used
            .attributes
            .iter()
            .map(|(name, count)| {
                // XML prescribes the types of its own attributes.
                let ty = match name.as_str() {
                    "xml:space" => "(default | preserve)",
                    "xml:id" => "ID",
                    _ => "CDATA",
                };
                let presence = if *count == used.count { "#REQUIRED" } else { "#IMPLIED" };
                format!("{name} {ty} {presence}")
            })
            .collect();
        let separator = if attributes.len() == 1 { " ".to_owned() } else { format!("\n{indent}{indent}") };
        if !attributes.is_empty() {
            lines.push(format!("{indent}<!ATTLIST {element}{separator}{}>", attributes.join(&separator)));
        }
    }
    lines.push("]>".to_owned());
    Some(lines.join("\n"))
}

/// The text to insert into `source`, and where; else why there is none.
pub fn generate(source: &str, indent: &str) -> Result<(usize, String), &'static str> {
    const BROKEN: &str = "The file is not well-formed XML. Fix its errors first.";
    match roxmltree::Document::parse(source) {
        Ok(_) => {}
        Err(roxmltree::Error::DtdDetected) => return Err("The file already has a DOCTYPE."),
        Err(_) => return Err(BROKEN),
    }
    let dtd = collect(source).and_then(|uses| document_type(&uses, indent)).ok_or(BROKEN)?;
    // Nothing may stand before the XML declaration.
    let declared = source.strip_prefix("<?xml").is_some_and(|rest| rest.starts_with(char::is_whitespace));
    let at = if declared { source.find("?>").map_or(0, |i| i + 2) } else { 0 };
    let before = if at > 0 { "\n" } else { "" };
    let own_line = source[at..].trim_start_matches([' ', '\t']).starts_with(['\r', '\n']);
    let after = if at > 0 && own_line { "" } else { "\n" };
    Ok((at, format!("{before}{dtd}{after}")))
}

impl DocView {
    pub(crate) fn generate_dtd(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.text(cx);
        match generate(&source, &self.indent.unit()) {
            Ok((at, text)) => {
                let caret = at + usize::from(at > 0);
                self.state.update(cx, |s, cx| {
                    s.edit_atomic(&[(at..at, text)], &[(caret..caret, false)], window, cx);
                    s.focus(window, cx);
                });
            }
            Err(reason) => {
                let text = format!("{}: {}", crate::locale::text("Cannot generate a DTD"), crate::locale::text(reason));
                self.say(crate::prompt::Level::Warning, text, cx)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn dtd(source: &str) -> String {
        document_type(&collect(source).unwrap(), "  ").unwrap()
    }

    #[test]
    fn every_element_and_attribute_is_declared_once_in_document_order() {
        let source = r#"<notes lang="en"><note id="1" done="no"><to>Ann</to></note><note id="2"><to>Bob</to><cc/></note></notes>"#;
        let wanted = "<!DOCTYPE notes [
  <!ELEMENT notes (note+)>
  <!ATTLIST notes lang CDATA #REQUIRED>
  <!ELEMENT note (to, cc?)>
  <!ATTLIST note
    id CDATA #REQUIRED
    done CDATA #IMPLIED>
  <!ELEMENT to (#PCDATA)>
  <!ELEMENT cc EMPTY>
]>";
        assert_eq!(dtd(source), wanted);
        let own = r#"<p:r xmlns:p="urn:p" p:a="1" xml:space="preserve" xml:id="i"/>"#;
        let wanted = "<!DOCTYPE p:r [
  <!ELEMENT p:r EMPTY>
  <!ATTLIST p:r
    xmlns:p CDATA #REQUIRED
    p:a CDATA #REQUIRED
    xml:space (default | preserve) #REQUIRED
    xml:id ID #REQUIRED>
]>";
        assert_eq!(dtd(own), wanted);
    }

    #[test]
    fn the_content_of_an_element() {
        for (source, wanted) in [
            ("<r><a/><b/></r>", "(a, b)"),
            ("<r><a/><a/><b/></r>", "(a+, b)"),
            ("<x><r><a/><b/></r><r><b/></r></x>", "(a?, b)"),
            ("<x><r><a/><a/></r><r/></x>", "(a*)"),
            ("<x><r><a/><c/></r><r><b/><c/></r><r><a/><b/></r></x>", "(a?, b?, c?)"),
            ("<x><r><c/></r><r><b/><c/></r></x>", "(b?, c)"),
            ("<x><r><a/><b/></r><r><b/><a/></r></x>", "(a | b)*"),
            ("<r><a/><b/><a/></r>", "(a | b)*"),
            ("<r>x<a/>y<b/></r>", "(#PCDATA | a | b)*"),
            ("<r>\n  <a/>\n  <!-- x -->\n</r>", "(a)"),
            ("<r><a/><![CDATA[ ]]></r>", "(#PCDATA | a)*"),
            ("<r><a/>&amp;</r>", "(#PCDATA | a)*"),
            ("<r></r>", "EMPTY"),
            ("<r><!-- x --></r>", "(#PCDATA)"),
            ("<r> </r>", "(#PCDATA)"),
            ("<r><r/></r>", "(r?)"),
        ] {
            let all = dtd(source);
            let line = all.lines().find_map(|l| l.trim().strip_prefix("<!ELEMENT r ")).unwrap();
            assert_eq!(line.strip_suffix('>'), Some(wanted), "{source}");
        }
    }

    #[test]
    fn the_declaration_stays_first() {
        const DTD: &str = "<!DOCTYPE r [\n  <!ELEMENT r EMPTY>\n]>";
        for (source, wanted) in [
            ("<!-- c -->\n<r/>\n", format!("{DTD}\n<!-- c -->\n<r/>\n")),
            ("<?xml version=\"1.0\"?>\n<r/>", format!("<?xml version=\"1.0\"?>\n{DTD}\n<r/>")),
            ("<?xml version=\"1.0\"?><r/>", format!("<?xml version=\"1.0\"?>\n{DTD}\n<r/>")),
            ("<?xml-stylesheet href=\"a.xsl\"?>\n<r/>", format!("{DTD}\n<?xml-stylesheet href=\"a.xsl\"?>\n<r/>")),
        ] {
            let (at, text) = generate(source, "  ").unwrap();
            assert_eq!(format!("{}{text}{}", &source[..at], &source[at..]), wanted);
        }
    }

    #[test]
    fn a_file_with_a_doctype_or_errors_is_left_alone() {
        assert_eq!(generate("<!DOCTYPE r><r/>", "  "), Err("The file already has a DOCTYPE."));
        for source in ["<r><a></r>", "<r>&nbsp;</r>", "", "<r/><r/>", "<r a='1' a='2'/>"] {
            assert_eq!(
                generate(source, "  "),
                Err("The file is not well-formed XML. Fix its errors first."),
                "{source}"
            );
        }
    }
}
