//! The nesting order only changes the presentation of a single directory.
//! In particular, a parent is still a file, and operations never include its visual children.
use std::collections::HashMap;

pub type Rules = Vec<(String, String)>;

pub fn parse(input: &str) -> Option<Rules> {
    let valid = |s: &str| s.len() > 1 && s.starts_with('.') && !s.contains(['/', '\\', '=', ' ']);
    input
        .split(',')
        .map(|item| {
            let (p, c) = item.split_once('=')?;
            let (p, c) = (p.trim(), c.trim());
            (valid(p) && valid(c) && p != c).then(|| (p.into(), c.into()))
        })
        .collect()
}

/// Pairs of (source row, extra indent). Directory rows are None.
/// A malformed cycle is left flat, so even hand-edited rules cannot hide files.
pub fn order(names: &[Option<&str>], rules: &Rules) -> Vec<(usize, usize)> {
    let files: HashMap<_, _> = names.iter().enumerate().filter_map(|(i, n)| Some(((*n)?, i))).collect();
    let mut children = vec![Vec::new(); names.len()];
    let mut roots = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let parent = name.and_then(|name| {
            rules.iter().find_map(|(p, c)| {
                let stem = name.strip_suffix(c)?;
                files.get(format!("{stem}{p}").as_str()).copied()
            })
        });
        match parent {
            Some(j) => children[j].push(i),
            None => roots.push((i, 0)),
        }
    }
    let mut stack = roots.into_iter().rev().collect::<Vec<_>>();
    let mut result = Vec::with_capacity(names.len());
    let mut seen = vec![false; names.len()];
    while let Some((i, depth)) = stack.pop() {
        result.push((i, depth));
        seen[i] = true;
        stack.extend(children[i].iter().rev().map(|&j| (j, depth + 1)));
    }
    result.extend(seen.iter().enumerate().filter_map(|(i, &s)| (!s).then_some((i, 0))));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visible_siblings_only_and_orphans_stay_visible() {
        let rules = parse(".js=.js.map, .ts=.js").unwrap();
        let names = [Some("app.js.map"), None, Some("app.ts"), Some("app.js"), Some("other.js.map")];
        assert_eq!(order(&names, &rules), [(1, 0), (2, 0), (3, 1), (0, 2), (4, 0)]);
        assert_eq!(order(&names[..3], &rules), [(0, 0), (1, 0), (2, 0)]);
        assert_eq!(order(&names, &vec![]), [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]);
    }
    #[test]
    fn bad_rules_and_cycles_cannot_hide_a_sibling() {
        assert!(parse(".js=../file").is_none());
        let rules = parse(".js=.ts, .ts=.js").unwrap();
        assert_eq!(order(&[Some("x.js"), Some("x.ts")], &rules), [(0, 0), (1, 0)]);
    }
}
