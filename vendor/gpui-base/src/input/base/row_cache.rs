//! OpenIDEA: share the final shaped, decorated, tab-expanded row across scroll frames.
use super::tab_stops::expand_tabs;
use gpui::{EditorRow, Pixels, ShapedLine, TextRun, WindowTextSystem};
use std::rc::{Rc, Weak};

static TRACE: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("KARYOFORGE_TRACE_ROWS").is_some());

const SLOTS: usize = 96;
const MAX_BYTES: usize = 512;
const MAX_RUNS: usize = 32;

struct Entry {
    row: usize,
    size: Pixels,
    tab: Pixels,
    runs: Vec<TextRun>,
    line: Rc<EditorRow>,
}

#[derive(Default)]
pub(super) struct RowCache {
    owner: Weak<WindowTextSystem>,
    generation: usize,
    slots: Vec<Option<Entry>>,
}

impl RowCache {
    pub(super) fn prepare(&mut self, system: &Rc<WindowTextSystem>) {
        let generation = system.font_generation();
        if self.owner.as_ptr() != Rc::as_ptr(system) || self.generation != generation {
            self.slots.clear();
            self.slots.resize_with(SLOTS, || None);
            self.owner = Rc::downgrade(system);
            self.generation = generation;
        }
    }

    pub(super) fn lookup(
        &self,
        row: usize,
        text: &str,
        size: Pixels,
        tab: Pixels,
        matches: impl FnOnce(&[TextRun]) -> bool,
    ) -> Option<(Rc<EditorRow>, &[TextRun])> {
        let old = self.slots[row % SLOTS].as_ref()?;
        if old.row != row || old.size != size || old.tab != tab || &*old.line.text != text || !matches(&old.runs) {
            return None;
        }
        if *TRACE {
            eprintln!("editor-layout hit");
        }
        Some((old.line.clone(), &old.runs))
    }

    pub(super) fn get_or_shape(
        &mut self,
        row: usize,
        text: &str,
        size: Pixels,
        tab: Pixels,
        runs: Vec<TextRun>,
        shape: impl FnOnce(&[TextRun]) -> ShapedLine,
    ) -> Rc<EditorRow> {
        if let Some((line, _)) = self.lookup(row, text, size, tab, |old| old == runs) {
            return line;
        }
        let slot = &mut self.slots[row % SLOTS];
        if *TRACE {
            eprintln!("editor-layout miss");
        }
        let mut line = shape(&runs);
        expand_tabs(&mut line, tab);
        let line = Rc::new(EditorRow::new(line));
        *slot = (text.len() <= MAX_BYTES && runs.len() <= MAX_RUNS).then(|| Entry {
            row,
            size,
            tab,
            runs,
            line: line.clone(),
        });
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    #[test]
    fn exact_hits_only_and_bounded_slots() {
        let mut cache = RowCache::default();
        cache.slots.resize_with(SLOTS, || None);
        let mut row = |index, text: &str, size, tab, runs| {
            cache.get_or_shape(index, text, px(size), px(tab), runs, |_| {
                let mut line = ShapedLine::default();
                line.text = text.to_string().into();
                line
            })
        };
        let a = row(0, "α", 14., 24., vec![]);
        assert!(Rc::ptr_eq(&a, &row(0, "α", 14., 24., vec![])));
        let b = row(0, "β", 14., 24., vec![]);
        assert!(!Rc::ptr_eq(&a, &b));
        let c = row(0, "β", 15., 24., vec![]);
        assert!(!Rc::ptr_eq(&b, &c));
        let d = row(0, "β", 15., 32., vec![]);
        assert!(!Rc::ptr_eq(&c, &d));
        let e = row(0, "β", 15., 32., vec![TextRun::default()]);
        assert!(!Rc::ptr_eq(&d, &e));
        let f = row(SLOTS, "β", 15., 32., vec![TextRun::default()]);
        assert!(!Rc::ptr_eq(&e, &f));
        let long = "x".repeat(MAX_BYTES + 1);
        assert!(!Rc::ptr_eq(&row(0, &long, 14., 24., vec![]), &row(0, &long, 14., 24., vec![])));
    }
}
