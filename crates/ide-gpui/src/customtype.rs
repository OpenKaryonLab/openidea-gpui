//! File types the user defines (Settings › Editor › File Types, `files.customFileTypes`): their files are coloured
//! by comment delimiters and four groups of words, plus quoted strings and numbers, as IDEA's custom file types are.

use crate::hints::TOKEN_TYPES;
use ide_core::settings::{CustomFileType, FileSettings};
use lsp_types::SemanticToken;

/// What the ids of these types start with; a definition's id is never taken over.
pub const ID_PREFIX: &str = "custom-";
pub const GROUPS: usize = 4;

const COMMENT: &str = "comment";
const STRING: &str = "string";
const NUMBER: &str = "number";
/// The colour of each keyword group.
const KEYWORDS: [&str; GROUPS] = ["keyword", "constant", "attribute", "function"];

/// The user's type behind the language `id`.
pub fn of(files: &FileSettings, id: &str) -> Option<CustomFileType> {
    id.starts_with(ID_PREFIX).then(|| files.custom_file_types.get(id).cloned()).flatten()
}

/// An id for a new type named `name` that `taken` does not have.
pub fn new_id(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let words = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    let slug = words.map(str::to_ascii_lowercase).collect::<Vec<_>>().join("-");
    let base = format!("{ID_PREFIX}{}", if slug.is_empty() { "type" } else { &slug });
    let mut id = base.clone();
    let mut n = 2;
    while taken(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Lower case where that is one character, so that positions stay those of the text.
fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    lower.next().filter(|_| lower.next().is_none()).unwrap_or(c)
}

/// `word`, found at `at`, is not a part of a longer word where its own first or last character is in `edge`.
fn stands_alone(line: &[char], at: usize, word: &[char], edge: fn(char) -> bool) -> bool {
    let end = at + word.len();
    let joined =
        |own: Option<&char>, next: Option<&char>| own.is_some_and(|c| edge(*c)) && next.is_some_and(|c| is_word(*c));
    !joined(word.first(), at.checked_sub(1).and_then(|i| line.get(i))) && !joined(word.last(), line.get(end))
}

struct Words {
    line_comment: Vec<char>,
    open: Vec<char>,
    close: Vec<char>,
    /// Longest first (`end if` before `end`); the first group that lists a word has it.
    keywords: Vec<(Vec<char>, usize)>,
    ignore_case: bool,
}

impl Words {
    fn new(ty: &CustomFileType) -> Self {
        let chars = |s: &str| s.trim().chars().collect::<Vec<_>>();
        let (open, close) = (chars(&ty.block_comment_start), chars(&ty.block_comment_end));
        let both = !open.is_empty() && !close.is_empty();
        let mut keywords: Vec<(Vec<char>, usize)> = Vec::new();
        for (group, words) in ty.keywords.iter().take(GROUPS).enumerate() {
            for word in words {
                let word: Vec<char> =
                    if ty.ignore_case { chars(word).into_iter().map(fold).collect() } else { chars(word) };
                if !word.is_empty() && !keywords.iter().any(|(w, _)| *w == word) {
                    keywords.push((word, group));
                }
            }
        }
        keywords.sort_by_key(|(w, _)| std::cmp::Reverse(w.len()));
        Self {
            line_comment: chars(&ty.line_comment),
            open: if both { open } else { Vec::new() },
            close: if both { close } else { Vec::new() },
            keywords,
            ignore_case: ty.ignore_case,
        }
    }
}

/// `REM` starts a comment as a word only, `$` anywhere.
fn delimiter_at(line: &[char], at: usize, delimiter: &[char]) -> bool {
    !delimiter.is_empty()
        && line[at..].starts_with(delimiter)
        && stands_alone(line, at, delimiter, char::is_alphanumeric)
}

/// Where the number starting at `at` ends: `0x1F`, `12`, `1.5e-3`; none when it is a part of a word.
fn number_end(line: &[char], at: usize) -> Option<usize> {
    let digits = |from: usize, hex: bool| {
        let ok = |c: &&char| if hex { c.is_ascii_hexdigit() } else { c.is_ascii_digit() };
        from + line[from.min(line.len())..].iter().take_while(ok).count()
    };
    let is = |i: usize, any: &str| line.get(i).is_some_and(|c| any.contains(*c));
    let mut end = digits(at, false);
    if end == at {
        return None;
    }
    if line[at] == '0' && is(at + 1, "xX") && digits(at + 2, true) > at + 2 {
        end = digits(at + 2, true);
    } else {
        if is(end, ".") && digits(end + 1, false) > end + 1 {
            end = digits(end + 1, false);
        }
        let sign = end + 1 + usize::from(is(end + 1, "+-"));
        if is(end, "eE") && digits(sign, false) > sign {
            end = digits(sign, false);
        }
    }
    line.get(end).is_none_or(|c| !is_word(*c)).then_some(end)
}

/// The colours of `text`: line, first character, length in characters and the kind.
fn spans(ty: &CustomFileType, text: &str) -> Vec<(u32, u32, u32, &'static str)> {
    let words = Words::new(ty);
    let find = |line: &[char], from: usize| {
        (from..=line.len().saturating_sub(words.close.len())).find(|&i| line[i..].starts_with(&words.close))
    };
    let block_first = words.open.len() >= words.line_comment.len();
    let mut out = Vec::new();
    let mut in_block = false;
    for (row, line) in text.lines().enumerate() {
        let line: Vec<char> = line.chars().collect();
        let folded: Vec<char> = if words.ignore_case { line.iter().copied().map(fold).collect() } else { line.clone() };
        let mut at = 0;
        while at < line.len() {
            let start = at;
            let opens = !in_block && delimiter_at(&line, at, &words.open);
            // `--[[` opens a block comment where `--` starts a line comment.
            let comments = !in_block && !(opens && block_first) && delimiter_at(&line, at, &words.line_comment);
            let kind = if comments {
                at = line.len();
                COMMENT
            } else if in_block || opens {
                let from = if opens { at + words.open.len() } else { at };
                let end = find(&line, from);
                in_block = end.is_none();
                at = end.map_or(line.len(), |e| e + words.close.len());
                COMMENT
            } else if let Some((word, group)) = words
                .keywords
                .iter()
                .find(|(w, _)| folded[at..].starts_with(w) && stands_alone(&folded, at, w, is_word))
            {
                at += word.len();
                KEYWORDS[*group]
            } else if matches!(line[at], '"' | '\'') {
                let quote = line[at];
                at += 1;
                while at < line.len() && line[at] != quote {
                    at += if line[at] == '\\' { 2 } else { 1 };
                }
                at = (at + 1).min(line.len());
                STRING
            } else if let Some(end) = number_end(&line, at) {
                at = end;
                NUMBER
            } else {
                // The rest of a plain word, so that a word inside it is not taken for a keyword or a number.
                let own = |c: char| {
                    let delimits = words.line_comment.first() == Some(&c) || words.open.first() == Some(&c);
                    c.is_alphanumeric() || is_word(c) && !delimits
                };
                at += line[at..].iter().take_while(|c| own(**c)).count().max(1);
                continue;
            };
            out.push((row as u32, start as u32, (at - start) as u32, kind));
        }
    }
    out
}

/// The editor's tokens of `text`.
pub fn tokens(ty: &CustomFileType, text: &str) -> Vec<SemanticToken> {
    let mut prev = (0, 0);
    let token = |(line, start, length, kind): (u32, u32, u32, &str)| {
        let delta_start = if line == prev.0 { start - prev.1 } else { start };
        let delta_line = line - prev.0;
        prev = (line, start);
        let token_type = TOKEN_TYPES.iter().position(|t| *t == kind).unwrap_or_default() as u32;
        SemanticToken { delta_line, delta_start, length, token_type, token_modifiers_bitset: 0 }
    };
    spans(ty, text).into_iter().map(token).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn ty(line: &str, block: (&str, &str), keywords: &[&[&str]]) -> CustomFileType {
        CustomFileType {
            line_comment: line.into(),
            block_comment_start: block.0.into(),
            block_comment_end: block.1.into(),
            keywords: keywords.iter().map(|g| g.iter().map(|w| (*w).to_owned()).collect()).collect(),
            ..Default::default()
        }
    }

    fn colours(ty: &CustomFileType, text: &str) -> Vec<(String, &'static str)> {
        let lines: Vec<&str> = text.lines().collect();
        let word = |(line, start, len, kind): (u32, u32, u32, &'static str)| {
            (lines[line as usize].chars().skip(start as usize).take(len as usize).collect(), kind)
        };
        spans(ty, text).into_iter().map(word).collect()
    }

    fn words<'a>(found: &'a [(String, &'static str)]) -> Vec<(&'a str, &'static str)> {
        found.iter().map(|(w, k)| (w.as_str(), *k)).collect()
    }

    #[test]
    fn words_comments_strings_and_numbers_have_their_colours() {
        let acme = ty("--", ("--[[", "]]"), &[&["end", "end if"], &["yes"], &["@tag"], &["go", "end"]]);
        let text = "end if ending end go yes @tag é 'a\\'b' -- end\nx --[[ end\nend ]] 0x1F 1.5e-3 a1 12b _end \"open";
        assert_eq!(
            words(&colours(&acme, text)),
            [
                ("end if", "keyword"),
                ("end", "keyword"),
                ("go", "function"),
                ("yes", "constant"),
                ("@tag", "attribute"),
                ("'a\\'b'", "string"),
                ("-- end", "comment"),
                ("--[[ end", "comment"),
                ("end ]]", "comment"),
                ("0x1F", "number"),
                ("1.5e-3", "number"),
                ("\"open", "string"),
            ]
        );
    }

    #[test]
    fn case_and_word_delimiters_follow_the_type() {
        let mut basic = ty("REM", ("", "x"), &[&["Print"]]);
        assert_eq!(
            words(&colours(&basic, "PRINT Print REMOTE REM Print")),
            [("Print", "keyword"), ("REM Print", "comment")]
        );
        basic.ignore_case = true;
        assert_eq!(words(&colours(&basic, "PRINT İ print")), [("PRINT", "keyword"), ("print", "keyword")]);
    }

    #[test]
    fn a_new_type_gets_an_id_of_its_own() {
        assert_eq!(new_id("Acme Rules!", |_| false), "custom-acme-rules");
        assert_eq!(new_id("Правила", |id| id == "custom-type"), "custom-type-2");
    }

    #[test]
    fn tokens_count_from_the_one_before() {
        let acme = ty("#", ("", ""), &[&["a"]]);
        let tokens = tokens(&acme, "a  a\n\n  # x");
        let at: Vec<_> = tokens.iter().map(|t| (t.delta_line, t.delta_start, t.length)).collect();
        assert_eq!(at, [(0, 0, 1), (0, 3, 1), (2, 2, 3)]);
    }
}
