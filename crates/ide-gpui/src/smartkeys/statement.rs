//! Move Statement in Ruby and Elixir, whose blocks end in words, not brackets: the syntax tree has the statements.

use super::Change;
use ide_core::{CancellationToken, LanguageId, Pos};
use ide_syntax::{Snapshot, StructureService, SyntaxNode};
use std::ops::Range;
use std::sync::{Arc, LazyLock};

pub(crate) static SERVICE: LazyLock<StructureService> = LazyLock::new(|| {
    let syntax = Arc::new(ide_language::Syntax::new());
    StructureService::new(Arc::new(ide_language::SyntaxCache::new(syntax)))
});

pub(crate) fn offset(text: &str, pos: Pos) -> usize {
    let start = text.split_inclusive('\n').take(pos.line as usize).map(str::len).sum::<usize>();
    let mut col = 0;
    let line = &text[start..];
    let end = line.char_indices().find(|(_, c)| {
        let found = col >= pos.col as usize || *c == '\n';
        col += c.len_utf16();
        found
    });
    start + end.map_or(line.len(), |(i, _)| i)
}

/// The whole lines of `node`, with the comment lines right above it; `None` when it shares them with other code.
fn lines(text: &str, node: &SyntaxNode) -> Option<Range<usize>> {
    let (from, to) = (offset(text, node.range.start), offset(text, node.range.end));
    let to = from + text[from..to].trim_end().len();
    let mut start = text[..from].rfind('\n').map_or(0, |i| i + 1);
    let end = text[to..].find('\n').map_or(text.len(), |i| to + i);
    let rest = text[to..end].trim();
    if !text[start..from].trim().is_empty() || !(rest.is_empty() || rest.starts_with('#')) {
        return None;
    }
    while start > 0 {
        let above = text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
        if !text[above..start].trim_start().starts_with('#') {
            break;
        }
        start = above;
    }
    Some(start..end)
}

/// The statement at `caret` swapped with the one before or after it in its block; `Some(None)` for the first or last
/// one, and `None` when there is no statement of whole lines there: the lines move then.
pub fn move_in(language: &str, text: &str, caret: usize, up: bool) -> Option<Option<Change>> {
    if text.len() > 1 << 20 {
        return None;
    }
    let start = text[..caret].rfind('\n').map_or(0, |i| i + 1);
    let pos = Pos::new(text[..start].matches('\n').count() as u32, text[start..caret].encode_utf16().count() as u32);
    let language = LanguageId::new(language);
    let found = SERVICE.structural_ranges(&Snapshot::text(&language, text), pos, &CancellationToken::new()).ok()?;
    let span = |n: &SyntaxNode| (n.range.start, std::cmp::Reverse(n.range.end));
    let inner = match (&found.statement, &found.declaration) {
        (Some(s), Some(d)) => span(s) >= span(d),
        (s, _) => s.is_some(),
    };
    let (node, previous, next) = if inner {
        (found.statement?, found.prev_statement, found.next_statement)
    } else {
        (found.declaration?, found.prev_declaration, found.next_declaration)
    };
    if node.error || node.missing {
        return None;
    }
    let own = lines(text, &node)?;
    let Some(other) = (if up { previous } else { next }).filter(|n| !n.error).and_then(|n| lines(text, &n)) else {
        return Some(None);
    };
    let (a, b) = if up { (other, own.clone()) } else { (own.clone(), other) };
    if a.end >= b.start {
        return None;
    }
    let gap = &text[a.end..b.start];
    let inside = caret.saturating_sub(own.start);
    let to = if up { a.start } else { a.start + b.len() + gap.len() };
    let insert = format!("{}{gap}{}", &text[b.clone()], &text[a.clone()]);
    Some(Some(Change { edits: vec![(a.start..b.end, insert)], caret: to + inside }))
}

#[cfg(test)]
mod tests {
    use super::move_in;

    fn moved(language: &str, marked: &str, up: bool) -> Option<Option<String>> {
        let (at, text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
        move_in(language, &text, at, up).map(|c| c.map(|c| c.marked(&text)))
    }

    #[test]
    fn a_ruby_statement_stays_in_its_branch() {
        let text = "begin\n  first\n  if a\n    b\n  end\n  la|st\nrescue E\n  c\nend\n";
        assert_eq!(moved("ruby", text, false), Some(None));
        assert_eq!(
            moved("ruby", text, true),
            Some(Some("begin\n  first\n  la|st\n  if a\n    b\n  end\nrescue E\n  c\nend\n".into()))
        );
    }

    #[test]
    fn a_ruby_heredoc_moves_with_its_statement() {
        assert_eq!(
            moved("ruby", "a = <|<~T\n  one\nT\nb = 1\n", false),
            Some(Some("b = 1\na = <|<~T\n  one\nT\n".into()))
        );
    }

    #[test]
    fn an_elixir_statement_moves_over_a_block() {
        let text = "def f do\n  a|()\n  if x do\n    b()\n  end\nrescue\n  _ -> c()\nend\n";
        let after = "def f do\n  if x do\n    b()\n  end\n  a|()\nrescue\n  _ -> c()\nend\n";
        assert_eq!(moved("elixir", text, false), Some(Some(after.into())));
        assert_eq!(moved("elixir", after, false), Some(None));
    }
}
