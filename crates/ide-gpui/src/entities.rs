//! Edit › Encode XML/HTML Special Characters: the selected text of an HTML or XML file with `<`, `>`, `&`, `"` and
//! `'` as entity references, and in HTML also the characters that have an HTML 4 entity name. Only text and attribute
//! values change: markup, comments, CDATA, scripts, styles and the references already there stay as they are.

use crate::actions::{Out, Sel};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

/// HTML 4 entity names by code point (hex); XML defines only the five of [`xml_name`].
const HTML: &str = "
  a0:nbsp a1:iexcl a2:cent a3:pound a4:curren a5:yen a6:brvbar a7:sect a8:uml a9:copy aa:ordf
  ab:laquo ac:not ad:shy ae:reg af:macr b0:deg b1:plusmn b2:sup2 b3:sup3 b4:acute b5:micro b6:para
  b7:middot b8:cedil b9:sup1 ba:ordm bb:raquo bc:frac14 bd:frac12 be:frac34 bf:iquest c0:Agrave
  c1:Aacute c2:Acirc c3:Atilde c4:Auml c5:Aring c6:AElig c7:Ccedil c8:Egrave c9:Eacute ca:Ecirc
  cb:Euml cc:Igrave cd:Iacute ce:Icirc cf:Iuml d0:ETH d1:Ntilde d2:Ograve d3:Oacute d4:Ocirc
  d5:Otilde d6:Ouml d7:times d8:Oslash d9:Ugrave da:Uacute db:Ucirc dc:Uuml dd:Yacute de:THORN
  df:szlig e0:agrave e1:aacute e2:acirc e3:atilde e4:auml e5:aring e6:aelig e7:ccedil e8:egrave
  e9:eacute ea:ecirc eb:euml ec:igrave ed:iacute ee:icirc ef:iuml f0:eth f1:ntilde f2:ograve
  f3:oacute f4:ocirc f5:otilde f6:ouml f7:divide f8:oslash f9:ugrave fa:uacute fb:ucirc fc:uuml
  fd:yacute fe:thorn ff:yuml 152:OElig 153:oelig 160:Scaron 161:scaron 178:Yuml 192:fnof 2c6:circ
  2dc:tilde 391:Alpha 392:Beta 393:Gamma 394:Delta 395:Epsilon 396:Zeta 397:Eta 398:Theta 399:Iota
  39a:Kappa 39b:Lambda 39c:Mu 39d:Nu 39e:Xi 39f:Omicron 3a0:Pi 3a1:Rho 3a3:Sigma 3a4:Tau 3a5:Upsilon
  3a6:Phi 3a7:Chi 3a8:Psi 3a9:Omega 3b1:alpha 3b2:beta 3b3:gamma 3b4:delta 3b5:epsilon 3b6:zeta
  3b7:eta 3b8:theta 3b9:iota 3ba:kappa 3bb:lambda 3bc:mu 3bd:nu 3be:xi 3bf:omicron 3c0:pi 3c1:rho
  3c2:sigmaf 3c3:sigma 3c4:tau 3c5:upsilon 3c6:phi 3c7:chi 3c8:psi 3c9:omega 3d1:thetasym 3d2:upsih
  3d6:piv 2002:ensp 2003:emsp 2009:thinsp 200c:zwnj 200d:zwj 200e:lrm 200f:rlm 2013:ndash 2014:mdash
  2018:lsquo 2019:rsquo 201a:sbquo 201c:ldquo 201d:rdquo 201e:bdquo 2020:dagger 2021:Dagger 2022:bull
  2026:hellip 2030:permil 2032:prime 2033:Prime 2039:lsaquo 203a:rsaquo 203e:oline 2044:frasl
  20ac:euro 2111:image 2118:weierp 211c:real 2122:trade 2135:alefsym 2190:larr 2191:uarr 2192:rarr
  2193:darr 2194:harr 21b5:crarr 21d0:lArr 21d1:uArr 21d2:rArr 21d3:dArr 21d4:hArr 2200:forall
  2202:part 2203:exist 2205:empty 2207:nabla 2208:isin 2209:notin 220b:ni 220f:prod 2211:sum
  2212:minus 2217:lowast 221a:radic 221d:prop 221e:infin 2220:ang 2227:and 2228:or 2229:cap 222a:cup
  222b:int 2234:there4 223c:sim 2245:cong 2248:asymp 2260:ne 2261:equiv 2264:le 2265:ge 2282:sub
  2283:sup 2284:nsub 2286:sube 2287:supe 2295:oplus 2297:otimes 22a5:perp 22c5:sdot 2308:lceil
  2309:rceil 230a:lfloor 230b:rfloor 25ca:loz 2660:spades 2663:clubs 2665:hearts 2666:diams";

fn xml_name(c: char) -> Option<&'static str> {
    Some(match c {
        '<' => "lt",
        '>' => "gt",
        '&' => "amp",
        '"' => "quot",
        '\'' => "apos",
        _ => return None,
    })
}

fn html_name(c: char) -> Option<&'static str> {
    static NAMES: OnceLock<HashMap<char, &'static str>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        HTML.split_whitespace()
            .filter_map(|e| e.split_once(':'))
            .filter_map(|(code, name)| Some((char::from_u32(u32::from_str_radix(code, 16).ok()?)?, name)))
            .collect()
    });
    xml_name(c).or_else(|| names.get(&c).copied())
}

/// Whether an entity or character reference starts here.
fn is_reference(t: &str) -> bool {
    let Some((body, _)) = t.strip_prefix('&').and_then(|r| r.split_once(';')) else { return false };
    let all = |s: &str, ok: fn(&char) -> bool| !s.is_empty() && s.chars().all(|c| ok(&c));
    match body.strip_prefix('#') {
        Some(n) => match n.strip_prefix(['x', 'X']) {
            Some(hex) => all(hex, char::is_ascii_hexdigit),
            None => all(n, char::is_ascii_digit),
        },
        None => body.starts_with(|c: char| c.is_ascii_alphabetic()) && all(body, char::is_ascii_alphanumeric),
    }
}

/// The end of the markup that starts at `at`, a `<`; `None` when the `<` is text.
fn markup_end(t: &str, at: usize) -> Option<usize> {
    let rest = &t[at..];
    let until = |close: &str| rest.find(close).map_or(t.len(), |i| at + i + close.len());
    if rest.starts_with("<!--") {
        return Some(until("-->"));
    }
    if rest.starts_with("<![CDATA[") {
        return Some(until("]]>"));
    }
    if rest.starts_with("<?") {
        return Some(until("?>"));
    }
    if rest.starts_with("<!") {
        // A document type may hold declarations between brackets.
        let (mut depth, mut quote) = (0, None);
        for (i, c) in rest.char_indices() {
            match (quote, c) {
                (Some(q), _) if q == c => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '[') => depth += 1,
                (None, ']') => depth -= 1,
                (None, '>') if depth <= 0 => return Some(at + i + 1),
                _ => {}
            }
        }
        return Some(t.len());
    }
    let name = rest[1..].strip_prefix('/').unwrap_or(&rest[1..]);
    if !name.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == ':') {
        return None;
    }
    let (mut quote, mut value) = (None, false);
    for (i, c) in rest.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), _) if q == c => (quote, value) = (None, false),
            (Some(_), _) => {}
            (None, '"' | '\'') if value => quote = Some(c),
            (None, '=') => value = true,
            (None, '>') => return Some(at + i + 1),
            (None, '<') => return Some(at + i),
            (None, c) if !c.is_whitespace() => value = false,
            _ => {}
        }
    }
    Some(t.len())
}

/// The attribute values of the tag `t[tag]`, without their quotes; an unterminated one is left out.
fn values(t: &str, tag: &Range<usize>, out: &mut Vec<Range<usize>>) {
    let mut at = tag.start;
    while let Some(eq) = t[at..tag.end].find('=') {
        let start = at + eq + 1;
        let start = start + (t[start..tag.end].len() - t[start..tag.end].trim_start().len());
        let rest = &t[start..tag.end];
        at = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => match rest[1..].find(q) {
                Some(len) => {
                    out.push(start + 1..start + 1 + len);
                    start + len + 2
                }
                None => return,
            },
            _ => {
                let len = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
                out.push(start..start + len);
                start + len
            }
        };
    }
}

/// The ranges of `t` that are character data: text and attribute values.
fn data(t: &str, html: bool) -> Vec<Range<usize>> {
    let (mut out, mut at, mut text) = (Vec::new(), 0, 0);
    while let Some(i) = t[at..].find('<') {
        let start = at + i;
        let Some(mut end) = markup_end(t, start) else {
            at = start + 1;
            continue;
        };
        out.push(text..start);
        let tag = &t[start..end];
        if tag.starts_with(|c| c == '<') && !tag.starts_with("<!") && !tag.starts_with("<?") {
            values(t, &(start..end), &mut out);
        }
        // Scripts and styles run to their closing tag whatever they hold.
        for name in ["script", "style"] {
            let opens = html
                && tag.get(1..=name.len()).is_some_and(|n| n.eq_ignore_ascii_case(name))
                && !tag[1 + name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '-');
            if opens && !tag.ends_with("/>") {
                let close = format!("</{name}");
                end = t[end..].to_ascii_lowercase().find(&close).map_or(t.len(), |i| end + i);
            }
        }
        (at, text) = (end, end);
    }
    out.push(text..t.len());
    out
}

/// Whether the action is offered for a file of `language`: IDEA has it in XML-based files only.
pub fn supported(language: &str) -> bool {
    matches!(language, "html" | "xml")
}

pub fn encode(t: &str, sels: &[Sel], language: &str) -> Option<Out> {
    if !supported(language) || sels.iter().all(|s| s.range().is_empty()) {
        return None;
    }
    let html = language == "html";
    let data = data(t, html);
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for s in sels {
        let r = s.range();
        for d in &data {
            let (from, to) = (d.start.max(r.start), d.end.min(r.end));
            if from >= to {
                continue;
            }
            for (i, c) in t[from..to].char_indices() {
                let name = if html { html_name(c) } else { xml_name(c) };
                if let Some(name) = name.filter(|_| !is_reference(&t[from + i..])) {
                    edits.push((from + i..from + i + c.len_utf8(), format!("&{name};")));
                }
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(r, _)| r.start);
    // Edits before a position move it; one that ends at it belongs to the selection that ends there.
    let moved =
        |p: usize| edits.iter().take_while(|(r, _)| r.end <= p).fold(p, |at, (r, text)| at + text.len() - r.len());
    let sels = sels.iter().map(|s| Sel { anchor: moved(s.anchor), head: moved(s.head) }).collect();
    Some(Out { edits, sels })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::splice;

    fn all(t: &str, language: &str) -> String {
        encode(t, &[Sel { anchor: 0, head: t.len() }], language).map_or(t.to_owned(), |o| splice(t, &o.edits))
    }

    #[test]
    fn text_and_attribute_values_change_and_markup_stays() {
        let t = "<a href=\"x?a=1&b=2\" title='it\"s'>1 < 2 & \"q\" &amp; &#39; \u{a9}</a><!-- a & b --><br/>";
        assert_eq!(
            all(t, "html"),
            "<a href=\"x?a=1&amp;b=2\" title='it&quot;s'>1 &lt; 2 &amp; &quot;q&quot; &amp; &#39; &copy;</a><!-- a & b --><br/>"
        );
        assert_eq!(all("<p>\u{a9} 'x'</p>", "xml"), "<p>\u{a9} &apos;x&apos;</p>", "XML names five characters only");
    }

    #[test]
    fn scripts_cdata_and_declarations_are_left_alone() {
        for (t, language) in [
            ("<script>if (a < b && c) \"x\"</script>", "html"),
            ("<style>a > b { }</style>", "html"),
            ("<r><![CDATA[a & b]]></r>", "xml"),
            ("<?xml version=\"1.0\"?><!DOCTYPE r [<!ENTITY a \"b\">]><r/>", "xml"),
        ] {
            assert_eq!(all(t, language), t);
        }
    }

    #[test]
    fn only_the_selection_changes_and_stays_selected() {
        let t = "<p>a & b & c</p>";
        let out = encode(t, &[Sel { anchor: 6, head: 3 }], "html").unwrap();
        assert_eq!(splice(t, &out.edits), "<p>a &amp; b & c</p>");
        assert_eq!(out.sels, [Sel { anchor: 10, head: 3 }]);
        assert!(encode(t, &[Sel::caret(5)], "html").is_none());
        assert!(encode("a & b", &[Sel { anchor: 0, head: 5 }], "rust").is_none());
    }
}
