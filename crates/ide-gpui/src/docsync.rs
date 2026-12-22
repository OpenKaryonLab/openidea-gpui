//! Keeps one editor buffer and the backend's document in step. Pure logic, no UI types.
//!
//! The backend owns the saved document. Local edits travel as UTF-16 change sets against a base
//! version, one request in flight; edits made meanwhile are composed into one pending change.
//! Backend-originated patches are transformed over the local edits that are not acknowledged yet.
//! When the two sides cannot be explained to each other the backend text is fetched and the local
//! text is sent as a minimal diff against it, so typing is never lost.

use ide_core::error::ErrorKind;
use ide_core::{ChangeSet, TextChange};
use ide_text::Document;
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    Keep(u32),
    Cut(u32),
    Put(String),
}

/// A text operation over UTF-16 units: keep, delete or insert, covering the whole base text.
/// Inserts always precede an adjacent delete and equal neighbours are merged, so equal
/// operations compare equal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Op {
    parts: Vec<Part>,
}

enum Piece<'a> {
    Keep(u32),
    Cut(u32),
    Put(&'a str),
}

impl Piece<'_> {
    fn len(&self) -> u32 {
        match self {
            Piece::Keep(n) | Piece::Cut(n) => *n,
            Piece::Put(s) => utf16_len(s),
        }
    }
}

struct Walker<'a> {
    parts: &'a [Part],
    i: usize,
    used: u32,
}

impl<'a> Walker<'a> {
    fn new(op: &'a Op) -> Self {
        Self { parts: &op.parts, i: 0, used: 0 }
    }

    fn peek(&self) -> Option<Piece<'a>> {
        Some(match self.parts.get(self.i)? {
            Part::Keep(n) => Piece::Keep(n - self.used),
            Part::Cut(n) => Piece::Cut(n - self.used),
            Part::Put(s) => Piece::Put(split_utf16(s, self.used).1),
        })
    }

    fn advance(&mut self, n: u32) {
        self.used += n;
        let whole = match &self.parts[self.i] {
            Part::Keep(n) | Part::Cut(n) => *n,
            Part::Put(s) => utf16_len(s),
        };
        if self.used >= whole {
            self.i += 1;
            self.used = 0;
        }
    }
}

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// Splits at a UTF-16 offset; an offset inside a surrogate pair rounds down.
fn split_utf16(s: &str, units: u32) -> (&str, &str) {
    let mut seen = 0;
    for (i, c) in s.char_indices() {
        if seen + c.len_utf16() as u32 > units {
            return s.split_at(i);
        }
        seen += c.len_utf16() as u32;
    }
    (s, "")
}

impl Op {
    fn keep(&mut self, n: u32) {
        if n == 0 {
            return;
        }
        match self.parts.last_mut() {
            Some(Part::Keep(k)) => *k += n,
            _ => self.parts.push(Part::Keep(n)),
        }
    }

    fn cut(&mut self, n: u32) {
        if n == 0 {
            return;
        }
        match self.parts.last_mut() {
            Some(Part::Cut(k)) => *k += n,
            _ => self.parts.push(Part::Cut(n)),
        }
    }

    fn put(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let n = self.parts.len();
        if let Some(Part::Put(p)) = self.parts.last_mut() {
            p.push_str(s);
        } else if matches!(self.parts.last(), Some(Part::Cut(_))) {
            match n.checked_sub(2).map(|i| &mut self.parts[i]) {
                Some(Part::Put(p)) => p.push_str(s),
                _ => self.parts.insert(n - 1, Part::Put(s.to_owned())),
            }
        } else {
            self.parts.push(Part::Put(s.to_owned()));
        }
    }

    fn push(&mut self, piece: Piece<'_>, len: u32) {
        match piece {
            Piece::Keep(_) => self.keep(len),
            Piece::Cut(_) => self.cut(len),
            Piece::Put(s) => self.put(split_utf16(s, len).0),
        }
    }

    fn base_len(&self) -> u32 {
        self.parts.iter().map(|p| if let Part::Keep(n) | Part::Cut(n) = p { *n } else { 0 }).sum()
    }

    fn is_noop(&self) -> bool {
        self.parts.iter().all(|p| matches!(p, Part::Keep(_)))
    }

    /// `None` when the changes do not fit a text of `base_len` units.
    fn from_changes(cs: &ChangeSet, base_len: u32) -> Option<Op> {
        let mut op = Op::default();
        let mut pos = 0;
        for c in &cs.changes {
            if c.from < pos || c.to < c.from || c.to > base_len {
                return None;
            }
            op.keep(c.from - pos);
            op.cut(c.to - c.from);
            op.put(&c.insert);
            pos = c.to;
        }
        op.keep(base_len - pos);
        Some(op)
    }

    fn replacing(base_len: u32, from: u32, to: u32, insert: &str) -> Op {
        let mut op = Op::default();
        op.keep(from);
        op.cut(to - from);
        op.put(insert);
        op.keep(base_len - to);
        op
    }

    fn changes(&self) -> ChangeSet {
        let mut out = Vec::new();
        let mut cur: Option<TextChange> = None;
        let mut pos = 0;
        for part in &self.parts {
            match part {
                Part::Keep(n) => {
                    out.extend(cur.take());
                    pos += n;
                }
                Part::Cut(n) => {
                    cur.get_or_insert_with(|| TextChange { from: pos, to: pos, insert: String::new() }).to += n;
                    pos += n;
                }
                Part::Put(s) => {
                    cur.get_or_insert_with(|| TextChange { from: pos, to: pos, insert: String::new() })
                        .insert
                        .push_str(s);
                }
            }
        }
        out.extend(cur);
        ChangeSet { changes: out }
    }

    /// The operation that does `self`, then `next`.
    fn compose(&self, next: &Op) -> Op {
        let (mut a, mut b, mut out) = (Walker::new(self), Walker::new(next), Op::default());
        loop {
            match (a.peek(), b.peek()) {
                (Some(Piece::Cut(n)), _) => {
                    out.cut(n);
                    a.advance(n);
                }
                (_, Some(Piece::Put(s))) => {
                    out.put(s);
                    b.advance(utf16_len(s));
                }
                (Some(x), Some(y)) => {
                    let k = x.len().min(y.len());
                    match (&x, &y) {
                        (Piece::Keep(_), Piece::Keep(_)) => out.keep(k),
                        (Piece::Keep(_), Piece::Cut(_)) => out.cut(k),
                        (Piece::Put(_), Piece::Keep(_)) => out.push(x, k),
                        _ => {}
                    }
                    a.advance(k);
                    b.advance(k);
                }
                // Mismatched lengths cannot happen between operations of one document.
                _ => break,
            }
        }
        out
    }

    /// For two operations on the same text, `(a', b')` so that `a` then `b'` and `b` then `a'`
    /// give the same text; inserts of `a` land first when both insert at one place.
    fn transform(a: &Op, b: &Op) -> (Op, Op) {
        let (mut wa, mut wb) = (Walker::new(a), Walker::new(b));
        let (mut a2, mut b2) = (Op::default(), Op::default());
        loop {
            match (wa.peek(), wb.peek()) {
                (Some(Piece::Put(s)), _) => {
                    let n = utf16_len(s);
                    a2.put(s);
                    b2.keep(n);
                    wa.advance(n);
                }
                (_, Some(Piece::Put(s))) => {
                    let n = utf16_len(s);
                    b2.put(s);
                    a2.keep(n);
                    wb.advance(n);
                }
                (Some(x), Some(y)) => {
                    let k = x.len().min(y.len());
                    match (&x, &y) {
                        (Piece::Keep(_), Piece::Keep(_)) => {
                            a2.keep(k);
                            b2.keep(k);
                        }
                        (Piece::Cut(_), Piece::Keep(_)) => a2.cut(k),
                        (Piece::Keep(_), Piece::Cut(_)) => b2.cut(k),
                        _ => {}
                    }
                    wa.advance(k);
                    wb.advance(k);
                }
                _ => break,
            }
        }
        (a2, b2)
    }
}

/// Replace a byte range of the editor text, as in "apply this to the editor". A batch is ordered
/// from the end of the text to its start, so each range is valid when its turn comes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replace {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Edit { base_version: u32, changes: ChangeSet },
    Snapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Awaiting {
    Nothing,
    Edit,
    Snapshot,
}

struct Patch {
    base_version: u32,
    version: u32,
    changes: ChangeSet,
}

pub struct DocSync {
    /// The text as the editor shows it (`\n` line breaks).
    mirror: Document,
    /// The backend version the local base text corresponds to.
    version: u32,
    inflight: Option<Op>,
    pending: Option<Op>,
    held: Vec<Patch>,
    awaiting: Awaiting,
    need_snapshot: bool,
    /// A patch changed the base under the request in flight, which the backend will refuse.
    rebased: bool,
    retried: bool,
    failed: Option<String>,
    /// Replaces applied to the editor for a patch whose edit events must not be sent back.
    echoes: VecDeque<Replace>,
    /// What the backend accepted from this client last, for the other views of the document.
    acked: Option<(u32, u32, ChangeSet)>,
}

impl DocSync {
    pub fn new(text: &str, version: u32) -> Self {
        Self {
            mirror: Document::new(text),
            version,
            inflight: None,
            pending: None,
            held: Vec::new(),
            awaiting: Awaiting::Nothing,
            need_snapshot: false,
            rebased: false,
            retried: false,
            failed: None,
            echoes: VecDeque::new(),
            acked: None,
        }
    }

    pub fn text(&self) -> String {
        self.mirror.text()
    }

    pub fn byte_slice(&self, range: std::ops::Range<usize>) -> Option<String> {
        self.mirror.rope().get_byte_slice(range).map(|slice| slice.to_string())
    }

    pub fn len_bytes(&self) -> usize {
        self.mirror.rope().len_bytes()
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    /// Nothing is waiting to reach the backend.
    pub fn is_idle(&self) -> bool {
        self.awaiting == Awaiting::Nothing
            && !self.need_snapshot
            && self.inflight.is_none()
            && self.pending.is_none()
            && self.held.is_empty()
    }

    /// Why local edits stopped reaching the backend, if they did.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Replaces applied to the editor that it has not reported back yet.
    pub fn has_echoes(&self) -> bool {
        !self.echoes.is_empty()
    }

    /// The snapshot could not be fetched: stop asking, so Save can say why.
    pub fn snapshot_failed(&mut self, message: String) {
        self.awaiting = Awaiting::Nothing;
        self.need_snapshot = false;
        self.failed = Some(message);
    }

    pub fn retry(&mut self) {
        if self.failed.take().is_some() {
            self.retried = false;
            self.need_snapshot = true;
        }
    }

    /// The connection to the backend is back: what was in flight is unsent again and the backend's text is
    /// asked for.
    pub fn resync(&mut self) {
        if let Some(sent) = self.inflight.take() {
            let next = self.pending.take();
            self.pending = Some(next.map_or_else(|| sent.clone(), |p| sent.compose(&p)));
        }
        self.held.clear();
        self.failed = None;
        (self.awaiting, self.retried, self.need_snapshot) = (Awaiting::Nothing, false, true);
    }

    /// The backend opened the file afresh and lost what it had of it: `text` at `version`. `keep` sends the
    /// editor's text there, otherwise the editor takes the backend's.
    pub fn reopened(&mut self, text: &str, version: u32, keep: bool) -> Vec<Replace> {
        self.resync();
        self.pending = keep.then(Op::default);
        self.snapshot(text, version)
    }

    fn compose_pending(&mut self, op: Op) {
        let next = match self.pending.take() {
            Some(p) => p.compose(&op),
            None => op,
        };
        self.pending = (!next.is_noop()).then_some(next);
    }

    fn apply_local(&mut self, from: u32, to: u32, insert: &str) {
        let len = self.mirror.len_utf16();
        let op = Op::replacing(len, from, to, insert);
        if self.mirror.apply(self.mirror.version(), &op.changes()).is_ok() {
            self.compose_pending(op);
        }
    }

    /// An edit the editor made: the bytes `start..old_end` of its text became `insert`. False for
    /// the editor's report of a patch applied from here, which the backend already has.
    pub fn local_edit(&mut self, start: usize, old_end: usize, insert: &str) -> bool {
        if let Some(echo) = self.echoes.front()
            && echo.start == start
            && echo.end == old_end
            && echo.text == insert
        {
            self.echoes.pop_front();
            return false;
        }
        let from = self.mirror.byte_to_offset(start);
        let to = self.mirror.byte_to_offset(old_end).max(from);
        self.apply_local(from, to, insert);
        true
    }

    /// The editor is about to report this replace, which is already in the mirror.
    pub fn expect_echo(&mut self, replace: Replace) {
        self.echoes.push_back(replace);
    }

    /// The editor's text is not what the edits reported: take it as it is.
    pub fn replace_local(&mut self, text: &str) {
        self.echoes.clear();
        let cs = self.mirror.diff(text);
        if let Some(op) = Op::from_changes(&cs, self.mirror.len_utf16())
            && self.mirror.apply(self.mirror.version(), &cs).is_ok()
        {
            self.compose_pending(op);
        }
    }

    /// The next request to send, if nothing is in flight.
    pub fn next_request(&mut self) -> Option<Request> {
        if self.failed.is_some() || self.awaiting != Awaiting::Nothing {
            return None;
        }
        if self.need_snapshot {
            self.awaiting = Awaiting::Snapshot;
            return Some(Request::Snapshot);
        }
        if self.inflight.is_some() {
            return None;
        }
        let op = self.pending.take()?;
        let changes = op.changes();
        self.inflight = Some(op);
        self.rebased = false;
        self.awaiting = Awaiting::Edit;
        Some(Request::Edit { base_version: self.version, changes })
    }

    /// Length of the backend text the next patch applies to.
    fn base_len(&self) -> u32 {
        match (&self.inflight, &self.pending) {
            (Some(op), _) | (None, Some(op)) => op.base_len(),
            (None, None) => self.mirror.len_utf16(),
        }
    }

    /// A backend-originated change; returns what to apply to the editor.
    pub fn patch(&mut self, base_version: u32, version: u32, changes: ChangeSet) -> Vec<Replace> {
        if version.wrapping_sub(self.version) as i32 <= 0 {
            return Vec::new();
        }
        if self.need_snapshot || self.awaiting == Awaiting::Snapshot {
            return Vec::new();
        }
        let patch = Patch { base_version, version, changes };
        if base_version == self.version.wrapping_add(1) && self.inflight.is_some() {
            self.held.push(patch);
            return Vec::new();
        }
        if base_version != self.version {
            self.need_snapshot = true;
            return Vec::new();
        }
        self.apply_patch(patch)
    }

    fn apply_patch(&mut self, patch: Patch) -> Vec<Replace> {
        let Some(mut theirs) = Op::from_changes(&patch.changes, self.base_len()) else {
            self.need_snapshot = true;
            return Vec::new();
        };
        if let Some(inflight) = self.inflight.take() {
            let (t, mine) = Op::transform(&theirs, &inflight);
            (theirs, self.inflight) = (t, Some(mine));
            self.rebased = true;
        }
        if let Some(pending) = self.pending.take() {
            let (t, mine) = Op::transform(&theirs, &pending);
            (theirs, self.pending) = (t, Some(mine));
        }
        self.version = patch.version;
        self.show(&theirs)
    }

    fn show(&mut self, op: &Op) -> Vec<Replace> {
        let cs = op.changes();
        let out: Vec<Replace> = cs
            .changes
            .iter()
            .rev()
            .map(|c| Replace {
                start: self.mirror.offset_to_byte(c.from),
                end: self.mirror.offset_to_byte(c.to),
                text: c.insert.clone(),
            })
            .collect();
        if self.mirror.apply(self.mirror.version(), &cs).is_err() {
            self.need_snapshot = true;
            return Vec::new();
        }
        self.echoes.extend(out.iter().cloned());
        out
    }

    /// The edit the backend accepted last as `(base_version, version, changes)`.
    pub fn take_acked(&mut self) -> Option<(u32, u32, ChangeSet)> {
        self.acked.take()
    }

    /// The backend applied the request in flight and is at `version` now.
    pub fn edit_ok(&mut self, version: u32) -> Vec<Replace> {
        self.awaiting = Awaiting::Nothing;
        let Some(sent) = self.inflight.take() else { return Vec::new() };
        if version != self.version.wrapping_add(1) {
            self.need_snapshot = true;
            self.held.clear();
            return Vec::new();
        }
        self.acked = Some((self.version, version, sent.changes()));
        self.version = version;
        self.retried = false;
        let mut out = Vec::new();
        for p in std::mem::take(&mut self.held) {
            out.extend(self.patch(p.base_version, p.version, p.changes));
        }
        out
    }

    /// The backend refused the request in flight.
    pub fn edit_failed(&mut self, kind: ErrorKind, message: String) {
        self.awaiting = Awaiting::Nothing;
        let Some(inflight) = self.inflight.take() else { return };
        self.pending = Some(match self.pending.take() {
            Some(p) => inflight.compose(&p),
            None => inflight,
        });
        match kind {
            ErrorKind::OutOfSync if self.rebased && self.held.is_empty() => {}
            ErrorKind::OutOfSync => self.need_snapshot = true,
            _ if !self.retried => {
                self.retried = true;
                self.need_snapshot = true;
            }
            _ => self.failed = Some(message),
        }
    }

    /// The backend text at `version`. Without local changes the editor takes it; otherwise the
    /// local text is sent as a diff against it.
    pub fn snapshot(&mut self, text: &str, version: u32) -> Vec<Replace> {
        self.awaiting = Awaiting::Nothing;
        self.need_snapshot = false;
        self.held.clear();
        self.version = version;
        let unsent = self.inflight.take().is_some() | self.pending.is_some();
        let backend = Document::new(text);
        let cs = backend.diff(&self.mirror.text());
        if unsent || cs.changes.is_empty() {
            self.pending = Op::from_changes(&cs, backend.len_utf16()).filter(|op| !op.is_noop());
            return Vec::new();
        }
        let back = self.mirror.diff(&backend.text());
        match Op::from_changes(&back, self.mirror.len_utf16()) {
            Some(op) => self.show(&op),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_lost_with_the_connection_is_sent_again() {
        let mut s = DocSync::new("one", 4);
        s.local_edit(3, 3, " two");
        assert!(matches!(s.next_request(), Some(Request::Edit { .. })));
        s.local_edit(7, 7, " three");
        s.resync();
        assert_eq!(s.next_request(), Some(Request::Snapshot));
        assert_eq!(s.snapshot("one two", 5), Vec::new(), "the first edit had arrived");
        let Some(Request::Edit { base_version: 5, changes }) = s.next_request() else { panic!("nothing is sent") };
        assert_eq!(changes.changes, vec![TextChange { from: 7, to: 7, insert: " three".into() }]);
    }

    #[test]
    fn a_reopened_document_keeps_the_unsaved_text_only_when_asked() {
        let mut kept = DocSync::new("saved + typed", 9);
        assert!(kept.reopened("saved", 1, true).is_empty());
        assert_eq!(kept.text(), "saved + typed");
        assert!(matches!(kept.next_request(), Some(Request::Edit { base_version: 1, .. })));
        let mut clean = DocSync::new("old", 9);
        assert!(!clean.reopened("new", 1, false).is_empty());
        assert_eq!(clean.text(), "new");
        assert!(clean.is_idle());
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn text(&mut self, max: usize) -> String {
            const PIECES: [&str; 8] = ["a", "xy", "Привет", "😀", "\n", "é", " ", "𝄞z"];
            (0..self.below(max + 1)).map(|_| PIECES[self.below(PIECES.len())]).collect()
        }
    }

    fn doc(text: &str) -> Document {
        Document::new(text)
    }

    fn run(text: &str, op: &Op) -> String {
        let mut d = doc(text);
        d.apply(0, &op.changes()).unwrap();
        d.text()
    }

    fn random_op(rng: &mut Rng, d: &Document) -> Op {
        let len = d.len_utf16();
        let mut op = Op::default();
        let mut pos = 0;
        while pos < len || rng.below(3) == 0 {
            let room = len - pos;
            match rng.below(4) {
                0 if room > 0 => {
                    let n = 1 + rng.below(room as usize) as u32;
                    op.keep(n);
                    pos += n;
                }
                1 if room > 0 => {
                    let n = 1 + rng.below(room.min(4) as usize) as u32;
                    op.cut(n);
                    pos += n;
                }
                2 => op.put(&rng.text(3)),
                _ if room == 0 => break,
                _ => {}
            }
        }
        op.keep(len - pos);
        // Offsets must not split a surrogate pair: round the whole op through the text.
        Op::from_changes(&op.changes(), len).unwrap()
    }

    /// Snaps a random operation to character boundaries by building it from whole chars.
    fn random_valid_op(rng: &mut Rng, d: &Document) -> Op {
        let chars: Vec<u32> = d.text().chars().map(|c| c.len_utf16() as u32).collect();
        let mut op = Op::default();
        let mut i = 0;
        while i < chars.len() {
            match rng.below(4) {
                0 | 1 => {
                    op.keep(chars[i]);
                    i += 1;
                }
                2 => {
                    op.cut(chars[i]);
                    i += 1;
                }
                _ => op.put(&rng.text(2)),
            }
        }
        if rng.below(2) == 0 {
            op.put(&rng.text(2));
        }
        op
    }

    #[test]
    fn compose_equals_applying_both() {
        let mut rng = Rng(7);
        for _ in 0..2000 {
            let text = rng.text(12);
            let d = doc(&text);
            let a = random_valid_op(&mut rng, &d);
            let mid = run(&text, &a);
            let b = random_valid_op(&mut rng, &doc(&mid));
            assert_eq!(run(&mid, &b), run(&text, &a.compose(&b)), "{text:?} {a:?} {b:?}");
        }
    }

    #[test]
    fn transform_converges() {
        let mut rng = Rng(11);
        for _ in 0..2000 {
            let text = rng.text(12);
            let d = doc(&text);
            let (a, b) = (random_valid_op(&mut rng, &d), random_valid_op(&mut rng, &d));
            let (a2, b2) = Op::transform(&a, &b);
            assert_eq!(run(&run(&text, &a), &b2), run(&run(&text, &b), &a2), "{text:?} {a:?} {b:?}");
        }
    }

    #[test]
    fn changes_round_trip() {
        let mut rng = Rng(3);
        for _ in 0..500 {
            let text = rng.text(10);
            let d = doc(&text);
            let op = random_valid_op(&mut rng, &d);
            assert_eq!(Op::from_changes(&op.changes(), d.len_utf16()), Some(op));
        }
        let _ = random_op;
    }

    #[test]
    fn rejects_changes_outside_the_text() {
        let cs = ChangeSet { changes: vec![TextChange { from: 2, to: 9, insert: String::new() }] };
        assert_eq!(Op::from_changes(&cs, 5), None);
    }

    /// The backend as a document plus the order in which the client hears of things.
    struct World {
        server: Document,
        editor: String,
        sync: DocSync,
        queue: VecDeque<Msg>,
        wire: Option<Request>,
        rng: Rng,
    }

    enum Msg {
        Patch(Patch),
        Edited(Result<u32, ErrorKind>),
        Snapshot(String, u32),
    }

    impl World {
        fn new(seed: u64, text: &str) -> Self {
            Self {
                server: doc(text),
                editor: text.to_owned(),
                sync: DocSync::new(text, 0),
                queue: VecDeque::new(),
                wire: None,
                rng: Rng(seed),
            }
        }

        fn type_locally(&mut self) {
            let chars: Vec<(usize, char)> = self.editor.char_indices().collect();
            let a = self.rng.below(chars.len() + 1);
            let b = (a + self.rng.below(3)).min(chars.len());
            let at = |i: usize| chars.get(i).map_or(self.editor.len(), |c| c.0);
            let (start, end) = (at(a), at(b));
            let insert = self.rng.text(2).replace('\n', "n");
            self.editor.replace_range(start..end, &insert);
            self.sync.local_edit(start, end, &insert);
            assert_eq!(self.sync.text(), self.editor);
        }

        fn server_patches(&mut self) {
            let text = self.server.text();
            let chars: Vec<(usize, char)> = text.char_indices().collect();
            let a = self.rng.below(chars.len() + 1);
            let b = (a + self.rng.below(3)).min(chars.len());
            let at = |i: usize| chars.get(i).map_or(text.len(), |c| c.0);
            let range = ide_core::Range::new(self.server.byte_to_pos(at(a)), self.server.byte_to_pos(at(b)));
            let new_text = self.rng.text(3);
            let base = self.server.version();
            let (cs, ..) = self.server.apply_edits(&[ide_core::TextEdit { range, new_text }]).unwrap();
            let patch = Msg::Patch(Patch { base_version: base, version: self.server.version(), changes: cs });
            // An event raised right after an edit can overtake that edit's response.
            let overtakes = matches!(self.queue.back(), Some(Msg::Edited(Ok(_)))) && self.rng.below(2) == 0;
            if overtakes {
                let last = self.queue.pop_back().unwrap();
                self.queue.push_back(patch);
                self.queue.push_back(last);
            } else {
                self.queue.push_back(patch);
            }
        }

        fn serve(&mut self) {
            match self.wire.take() {
                Some(Request::Edit { base_version, changes }) => {
                    let r = self.server.apply(base_version, &changes).map(|_| self.server.version());
                    self.queue.push_back(Msg::Edited(r.map_err(|e| e.kind)));
                }
                Some(Request::Snapshot) => {
                    self.queue.push_back(Msg::Snapshot(self.server.text(), self.server.version()));
                }
                None => {}
            }
        }

        fn deliver(&mut self) {
            let Some(msg) = self.queue.pop_front() else { return };
            let replaces = match msg {
                Msg::Patch(p) => self.sync.patch(p.base_version, p.version, p.changes),
                Msg::Edited(Ok(v)) => self.sync.edit_ok(v),
                Msg::Edited(Err(k)) => {
                    self.sync.edit_failed(k, "refused".into());
                    Vec::new()
                }
                Msg::Snapshot(t, v) => self.sync.snapshot(&t, v),
            };
            for r in replaces {
                self.editor.replace_range(r.start..r.end, &r.text);
                // The editor reports each replace back, and it must be recognised.
                assert!(!self.sync.local_edit(r.start, r.end, &r.text));
            }
            assert_eq!(self.sync.text(), self.editor);
        }

        fn pump(&mut self) {
            if self.wire.is_none() {
                self.wire = self.sync.next_request();
            }
        }

        fn settle(&mut self) {
            for _ in 0..1000 {
                self.pump();
                if self.wire.is_some() {
                    self.serve();
                } else if self.queue.is_empty() {
                    break;
                }
                while !self.queue.is_empty() {
                    self.deliver();
                }
            }
        }
    }

    #[test]
    fn typing_and_patches_converge() {
        for seed in 1..300 {
            let mut w = World::new(seed, "héllo\nwörld 😀\nend");
            for _ in 0..60 {
                match w.rng.below(6) {
                    0 | 1 => w.type_locally(),
                    2 => w.server_patches(),
                    3 => w.pump(),
                    4 => w.serve(),
                    _ => w.deliver(),
                }
            }
            w.settle();
            assert!(w.sync.is_idle(), "seed {seed} not idle");
            assert_eq!(w.server.text(), w.editor, "seed {seed}");
        }
    }

    #[test]
    fn typing_during_flight_is_composed_into_one_request() {
        let mut s = DocSync::new("abc", 4);
        s.local_edit(3, 3, "d");
        let Some(Request::Edit { base_version: 4, .. }) = s.next_request() else { panic!() };
        s.local_edit(4, 4, "e");
        s.local_edit(5, 5, "f");
        assert_eq!(s.next_request(), None);
        assert!(s.edit_ok(5).is_empty());
        let Some(Request::Edit { base_version: 5, changes }) = s.next_request() else { panic!() };
        assert_eq!(changes.changes, vec![TextChange { from: 4, to: 4, insert: "ef".into() }]);
    }

    #[test]
    fn typing_then_undoing_sends_nothing() {
        let mut s = DocSync::new("abc", 0);
        s.local_edit(1, 1, "X");
        s.local_edit(1, 2, "");
        assert_eq!(s.next_request(), None);
        assert!(s.is_idle());
    }

    #[test]
    fn local_edits_are_converted_to_utf16() {
        let mut s = DocSync::new("😀é", 0);
        s.local_edit(4, 6, "x");
        let Some(Request::Edit { changes, .. }) = s.next_request() else { panic!() };
        assert_eq!(changes.changes, vec![TextChange { from: 2, to: 3, insert: "x".into() }]);
    }

    #[test]
    fn patch_racing_an_unacknowledged_edit_rebases_and_resends() {
        let mut s = DocSync::new("hello world", 0);
        s.local_edit(5, 5, ",");
        assert!(matches!(s.next_request(), Some(Request::Edit { base_version: 0, .. })));
        let cs = ChangeSet { changes: vec![TextChange { from: 0, to: 5, insert: "HELLO".into() }] };
        let shown = s.patch(0, 1, cs);
        assert_eq!(shown, vec![Replace { start: 0, end: 5, text: "HELLO".into() }]);
        assert_eq!(s.text(), "HELLO, world");
        s.edit_failed(ErrorKind::OutOfSync, String::new());
        let Some(Request::Edit { base_version: 1, changes }) = s.next_request() else { panic!() };
        assert_eq!(changes.changes, vec![TextChange { from: 5, to: 5, insert: ",".into() }]);
    }

    #[test]
    fn unexplained_out_of_sync_fetches_a_snapshot_and_keeps_local_typing() {
        let mut s = DocSync::new("one\ntwo", 0);
        s.local_edit(3, 3, "!");
        assert!(matches!(s.next_request(), Some(Request::Edit { .. })));
        s.edit_failed(ErrorKind::OutOfSync, String::new());
        assert_eq!(s.next_request(), Some(Request::Snapshot));
        assert!(s.snapshot("one\nTWO", 7).is_empty());
        let Some(Request::Edit { base_version: 7, changes }) = s.next_request() else { panic!() };
        let mut server = doc("one\nTWO");
        server.apply(0, &changes).unwrap();
        assert_eq!(server.text(), s.text());
    }

    #[test]
    fn snapshot_without_local_changes_is_adopted() {
        let mut s = DocSync::new("a", 0);
        assert!(s.patch(5, 6, ChangeSet::default()).is_empty());
        assert_eq!(s.next_request(), Some(Request::Snapshot));
        let shown = s.snapshot("abc", 6);
        assert_eq!(shown, vec![Replace { start: 1, end: 1, text: "bc".into() }]);
        assert_eq!(s.text(), "abc");
        assert!(s.is_idle());
    }

    #[test]
    fn patches_older_than_the_snapshot_are_ignored() {
        let mut s = DocSync::new("a", 3);
        assert!(
            s.patch(1, 2, ChangeSet { changes: vec![TextChange { from: 0, to: 0, insert: "x".into() }] }).is_empty()
        );
        assert_eq!(s.text(), "a");
    }

    #[test]
    fn a_refused_edit_is_retried_once_then_reported() {
        let mut s = DocSync::new("a", 0);
        s.local_edit(1, 1, "b");
        s.next_request();
        s.edit_failed(ErrorKind::InvalidInput, "bad".into());
        assert_eq!(s.next_request(), Some(Request::Snapshot));
        s.snapshot("a", 0);
        assert!(matches!(s.next_request(), Some(Request::Edit { .. })));
        s.edit_failed(ErrorKind::InvalidInput, "bad".into());
        assert_eq!(s.failure(), Some("bad"));
        assert_eq!(s.next_request(), None);
        assert!(!s.is_idle());
    }

    #[test]
    fn a_patch_applied_to_the_editor_is_not_sent_back() {
        let mut s = DocSync::new("ab", 0);
        let shown = s.patch(0, 1, ChangeSet { changes: vec![TextChange { from: 1, to: 1, insert: "X".into() }] });
        assert_eq!(shown.len(), 1);
        assert!(!s.local_edit(1, 1, "X"));
        assert_eq!(s.next_request(), None);
        assert!(s.local_edit(1, 1, "X"));
    }

    #[test]
    fn replace_local_drops_an_echo_that_never_came_back() {
        let mut s = DocSync::new("ab", 0);
        s.expect_echo(Replace { start: 1, end: 1, text: "X".into() });
        assert!(s.has_echoes());
        s.replace_local("ab");
        assert!(!s.has_echoes());
        assert!(s.local_edit(1, 1, "X"), "an equal edit after the stale echo is the user's");
    }
}
