//! Customize Main Toolbar: which title bar widgets show, left, center or right (`workbench/mainToolbar.ts`), saved in `appearance.mainToolbar`.

use ide_core::settings::MainToolbarSettings;

pub const PROJECT: &str = "project";
pub const VCS: &str = "vcs.branch";
pub const BUILD: &str = "build.project";
pub const RUN: &str = "run.widget";
const ACTION: &str = "action:";
pub const SEARCH: &str = "action:navigate.searchEverywhere";

/// The widgets the title bar has, in their default order: id, menu label, whether the default side is the left.
pub const WIDGETS: [(&str, &str, bool); 5] = [
    (PROJECT, "Project Widget", true),
    (VCS, "VCS Widget", true),
    (BUILD, "Build Project", false),
    (RUN, "Run Widget", false),
    (SEARCH, "Search Everywhere", false),
];

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// The saved layout, or the default one; a widget saved nowhere (not even as hidden) goes to its default side's end.
pub fn layout(saved: Option<&MainToolbarSettings>) -> MainToolbarSettings {
    let Some(saved) = saved else {
        return MainToolbarSettings {
            left: ids(&[PROJECT, VCS]),
            right: ids(&[BUILD, RUN, SEARCH]),
            ..Default::default()
        };
    };
    let mut out = saved.clone();
    for (id, _, left) in WIDGETS {
        let known = [&saved.left, &saved.center, &saved.right, &saved.hidden].iter().any(|l| l.iter().any(|x| x == id));
        if !known && !id.starts_with(ACTION) {
            if left { &mut out.left } else { &mut out.right }.push(id.to_owned());
        }
    }
    out
}

pub fn shown(layout: &MainToolbarSettings, id: &str) -> bool {
    [&layout.left, &layout.center, &layout.right].iter().any(|l| l.iter().any(|x| x == id))
}

/// Shows or hides `id`; an id the title bar does not have changes nothing.
pub fn toggle(saved: Option<&MainToolbarSettings>, id: &str) -> MainToolbarSettings {
    let mut l = layout(saved);
    let Some(&(id, _, left)) = WIDGETS.iter().find(|w| w.0 == id) else { return l };
    if shown(&l, id) {
        for list in [&mut l.left, &mut l.center, &mut l.right] {
            list.retain(|x| x != id);
        }
        if !id.starts_with(ACTION) {
            l.hidden.push(id.to_owned());
        }
    } else {
        l.hidden.retain(|x| x != id);
        if left { &mut l.left } else { &mut l.right }.push(id.to_owned());
    }
    l
}

/// The widget ids to draw in one zone: the ones the title bar has, in the saved order.
pub fn known<'a>(zone: &'a [String]) -> impl Iterator<Item = &'static str> + 'a {
    zone.iter().filter_map(|id| WIDGETS.iter().find(|w| w.0 == id).map(|w| w.0))
}

/// The three groups of the title bar, as the Customize Main Toolbar dialog lists them.
pub const ZONES: [&str; 3] = ["Left", "Center", "Right"];

pub fn zone(l: &MainToolbarSettings, z: usize) -> &Vec<String> {
    match z {
        0 => &l.left,
        1 => &l.center,
        _ => &l.right,
    }
}

fn zone_mut(l: &mut MainToolbarSettings, z: usize) -> &mut Vec<String> {
    match z {
        0 => &mut l.left,
        1 => &mut l.center,
        _ => &mut l.right,
    }
}

/// Moves entry `from` (group, index) to `to` (group, index in the list before the move); out of range ends the group.
pub fn move_entry(l: &MainToolbarSettings, from: (usize, usize), to: (usize, usize)) -> MainToolbarSettings {
    let mut out = l.clone();
    if from.1 >= zone(l, from.0).len() {
        return out;
    }
    let id = zone_mut(&mut out, from.0).remove(from.1);
    let mut at = to.1;
    if from.0 == to.0 && from.1 < at {
        at -= 1;
    }
    let list = zone_mut(&mut out, to.0);
    list.insert(at.min(list.len()), id);
    out
}

/// Takes entry `at` off the title bar; a widget is remembered as hidden so it is not added back.
pub fn remove_entry(l: &MainToolbarSettings, at: (usize, usize)) -> MainToolbarSettings {
    let mut out = l.clone();
    if at.1 >= zone(l, at.0).len() {
        return out;
    }
    let id = zone_mut(&mut out, at.0).remove(at.1);
    if !id.starts_with(ACTION) && !out.hidden.contains(&id) {
        out.hidden.push(id);
    }
    out
}

/// Puts a hidden widget (or one not shown) back into group `z`, after index `after` or at the end.
pub fn add_entry(l: &MainToolbarSettings, id: &str, z: usize, after: Option<usize>) -> MainToolbarSettings {
    let mut out = l.clone();
    out.hidden.retain(|x| x != id);
    for list in [&mut out.left, &mut out.center, &mut out.right] {
        list.retain(|x| x != id);
    }
    let list = zone_mut(&mut out, z);
    let at = after.map_or(list.len(), |i| (i + 1).min(list.len()));
    list.insert(at, id.to_owned());
    out
}

/// The widgets the title bar has that no group shows, to add back.
pub fn addable(l: &MainToolbarSettings) -> Vec<&'static str> {
    WIDGETS.iter().map(|w| w.0).filter(|id| !shown(l, id)).collect()
}

pub fn label(id: &str) -> &'static str {
    WIDGETS.iter().find(|w| w.0 == id).map_or("", |w| w.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_is_the_title_bar_order() {
        let l = layout(None);
        assert_eq!((l.left, l.center, l.right), (ids(&[PROJECT, VCS]), vec![], ids(&[BUILD, RUN, SEARCH])));
    }

    #[test]
    fn hide_then_show_round_trips_to_the_same_zone() {
        let hidden = toggle(None, RUN);
        assert!(!shown(&hidden, RUN) && hidden.hidden == ids(&[RUN]));
        let back = toggle(Some(&hidden), RUN);
        assert_eq!((back.right, back.hidden), (ids(&[BUILD, SEARCH, RUN]), vec![]));
    }

    #[test]
    fn hidden_actions_leave_no_trace_and_come_back_on_the_right() {
        let off = toggle(None, SEARCH);
        assert!(off.hidden.is_empty() && !shown(&off, SEARCH) && !shown(&layout(Some(&off)), SEARCH));
        assert_eq!(toggle(Some(&off), SEARCH).right, ids(&[BUILD, RUN, SEARCH]));
    }

    #[test]
    fn unknown_ids_are_ignored() {
        assert_eq!(toggle(None, "nope"), layout(None));
        let saved = MainToolbarSettings { left: ids(&["nope", PROJECT]), ..Default::default() };
        assert_eq!(known(&layout(Some(&saved)).left).collect::<Vec<_>>(), [PROJECT, VCS]);
    }

    #[test]
    fn entries_move_within_and_between_groups() {
        let l = layout(None);
        let down = move_entry(&l, (2, 0), (2, 3));
        assert_eq!(down.right, ids(&[RUN, SEARCH, BUILD]));
        let up = move_entry(&l, (2, 2), (2, 0));
        assert_eq!(up.right, ids(&[SEARCH, BUILD, RUN]));
        let across = move_entry(&l, (0, 1), (1, 0));
        assert_eq!((across.left, across.center), (ids(&[PROJECT]), ids(&[VCS])));
        assert_eq!(move_entry(&l, (1, 0), (0, 0)), l, "nothing to move");
    }

    #[test]
    fn removed_widgets_can_be_added_back_where_chosen() {
        let off = remove_entry(&layout(None), (0, 1));
        assert_eq!((off.left.clone(), off.hidden.clone()), (ids(&[PROJECT]), ids(&[VCS])));
        assert_eq!(addable(&off), [VCS]);
        let back = add_entry(&off, VCS, 2, Some(0));
        assert_eq!((back.right, back.hidden), (ids(&[BUILD, VCS, RUN, SEARCH]), vec![]));
        let search = remove_entry(&layout(None), (2, 2));
        assert!(search.hidden.is_empty() && addable(&search) == [SEARCH]);
    }

    #[test]
    fn hidden_widgets_are_not_added_back() {
        let saved = MainToolbarSettings { hidden: ids(&[VCS]), ..Default::default() };
        let l = layout(Some(&saved));
        assert!(!shown(&l, VCS) && shown(&l, PROJECT) && shown(&l, RUN) && !shown(&l, SEARCH));
    }
}
