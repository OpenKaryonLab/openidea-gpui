//! What plugins add to Run and Debug output: highlight rules and links that run one of their commands. The host
//! validated the patterns; the plugin never sees the output, only the text of a link that was clicked.

use super::ui::{self, RunCommand};
use crate::links::{self, Link};
use alacritty_terminal::vte::ansi::NamedColor;
use gpui_kit::*;
use ide_host::plugins::PluginHost;
use regex::{Regex, RegexBuilder};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

/// The characters of a line the rules see.
const MAX_TEXT: usize = 2000;
/// Styled matches kept per line.
const MAX_RANGES: usize = 200;

/// What a rule changes about its text; `None` and `false` keep the text's own.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub fg: Option<NamedColor>,
    pub bg: Option<NamedColor>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub dim: bool,
}

impl Look {
    fn new(fg: Option<&str>, bg: Option<&str>, styles: &[String]) -> Self {
        let has = |s: &str| styles.iter().any(|x| x == s);
        Self {
            fg: fg.and_then(color),
            bg: bg.and_then(color),
            bold: has("bold"),
            italic: has("italic"),
            underline: has("underline"),
            strike: has("strikethrough"),
            dim: has("dim"),
        }
    }

    /// `self` with what `over` sets on top.
    pub fn with(self, over: Self) -> Self {
        Self {
            fg: over.fg.or(self.fg),
            bg: over.bg.or(self.bg),
            bold: self.bold || over.bold,
            italic: self.italic || over.italic,
            underline: self.underline || over.underline,
            strike: self.strike || over.strike,
            dim: self.dim || over.dim,
        }
    }
}

fn color(name: &str) -> Option<NamedColor> {
    use NamedColor::*;
    let (bright, base) = name.strip_prefix("bright-").map_or((false, name), |n| (true, n));
    let color = match base {
        "black" => Black,
        "red" => Red,
        "green" => Green,
        "yellow" => Yellow,
        "blue" => Blue,
        "magenta" => Magenta,
        "cyan" => Cyan,
        "white" => White,
        _ => return None,
    };
    Some(if bright { color.to_bright() } else { color })
}

struct LinkRule {
    pattern: Regex,
    plugin: String,
    command: String,
    argument: Option<String>,
    tooltip: Option<String>,
    look: Look,
}

/// The enabled rules of every plugin, in plugin id order and then list order.
#[derive(Default)]
pub struct Rules {
    looks: Vec<(Regex, bool, Look)>,
    links: Vec<LinkRule>,
}

/// A stretch of a line that looks alike, in byte offsets.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub range: Range<usize>,
    pub look: Look,
    pub link: Option<Link>,
}

#[derive(Default)]
struct Current(BTreeMap<Arc<str>, Arc<Rules>>);

impl Global for Current {}

pub fn rules(window: &Arc<str>, cx: &App) -> Arc<Rules> {
    cx.try_global::<Current>().and_then(|c| c.0.get(window).cloned()).unwrap_or_default()
}

/// Reads the rules of the plugins `window` has again.
pub(super) fn refresh(window: &Arc<str>, plugins: &PluginHost, cx: &mut App) {
    let compile = |pattern: &str, ignore| RegexBuilder::new(pattern).case_insensitive(ignore).build().ok();
    let looks = plugins.console_rules().into_iter().filter(|(plugin, _)| ui::runs(plugin, window, cx));
    let looks = looks.flat_map(|(_, rules)| rules).filter(|r| r.enabled);
    let looks = looks.filter_map(|r| {
        let look = Look::new(r.foreground.as_deref(), r.background.as_deref(), &r.styles);
        Some((compile(&r.pattern, r.ignore_case)?, r.whole_line, look))
    });
    let links = plugins.console_links().into_iter().filter(|(plugin, _)| ui::runs(plugin, window, cx)).flat_map(
        |(plugin, rules)| rules.into_iter().filter(|r| r.enabled).map(move |r| (plugin.clone(), r)).collect::<Vec<_>>(),
    );
    let links = links.filter_map(|(plugin, r)| {
        Some(LinkRule {
            pattern: compile(&r.pattern, r.ignore_case)?,
            plugin,
            look: Look::new(r.foreground.as_deref(), None, &r.styles),
            command: r.command,
            argument: r.argument,
            tooltip: r.tooltip,
        })
    });
    let rules = Rules { looks: looks.collect(), links: links.collect() };
    cx.default_global::<Current>().0.insert(window.clone(), Arc::new(rules));
    cx.refresh_windows();
}

fn seen(text: &str) -> &str {
    text.char_indices().nth(MAX_TEXT).map_or(text, |(end, _)| &text[..end])
}

impl Rules {
    pub fn is_empty(&self) -> bool {
        self.looks.is_empty() && self.links.is_empty()
    }

    /// The plugin links of a line, in order; an earlier rule wins where matches overlap.
    fn matches(&self, text: &str) -> Vec<(Range<usize>, &LinkRule)> {
        let mut out: Vec<(Range<usize>, &LinkRule)> = Vec::new();
        for rule in &self.links {
            for m in rule.pattern.find_iter(seen(text)).filter(|m| !m.is_empty()) {
                if out.len() < MAX_RANGES && !out.iter().any(|(r, _)| m.start() < r.end && r.start < m.end()) {
                    out.push((m.range(), rule));
                }
            }
        }
        out.sort_by_key(|(r, _)| r.start);
        out
    }

    /// The links of a line: the app's own, and the plugins' where those leave room.
    pub fn links(&self, text: &str) -> Vec<Link> {
        let mut out = links::find_links(text);
        for (range, rule) in self.matches(text) {
            let start = text[..range.start].chars().count();
            let end = start + text[range.clone()].chars().count();
            if out.iter().any(|l| start < l.range().1 && l.range().0 < end) {
                continue;
            }
            let arg = serde_json::json!({"text": &text[range], "line": text, "argument": rule.argument});
            out.push(Link::Plugin {
                start,
                end,
                tooltip: rule.tooltip.clone(),
                run: RunCommand {
                    plugin: rule.plugin.clone(),
                    command: rule.command.clone(),
                    arg: Some(arg.to_string()),
                    ..RunCommand::default()
                },
            });
        }
        out.sort_by_key(|l| l.range().0);
        out
    }

    /// How each byte range of a line looks: the first whole-line rule under the match-only ones, earlier rules first,
    /// and a link's own look on top. Ranges nothing applies to are left out.
    pub fn looks(&self, text: &str) -> Vec<(Range<usize>, Look)> {
        let seen = seen(text);
        let line = self.looks.iter().find(|(re, whole, _)| *whole && re.is_match(seen)).map(|(.., look)| *look);
        let mut parts: Vec<(Range<usize>, Look)> = Vec::new();
        for (re, _, look) in self.looks.iter().filter(|(_, whole, _)| !whole) {
            for m in re.find_iter(seen).filter(|m| !m.is_empty()) {
                if parts.len() >= MAX_RANGES {
                    break;
                }
                let mut covered: Vec<_> = parts.iter().map(|(r, _)| r.clone()).collect();
                covered.sort_by_key(|r| r.start);
                let mut from = m.start();
                for r in covered.into_iter().filter(|r| r.end > m.start() && r.start < m.end()) {
                    if r.start > from {
                        parts.push((from..r.start, *look));
                    }
                    from = from.max(r.end);
                }
                if from < m.end() {
                    parts.push((from..m.end(), *look));
                }
            }
        }
        let links: Vec<_> = self.matches(text).into_iter().map(|(r, rule)| (r, rule.look)).collect();
        let mut edges: Vec<usize> = parts.iter().chain(&links).flat_map(|(r, _)| [r.start, r.end]).collect();
        edges.extend([0, text.len()]);
        edges.sort_unstable();
        edges.dedup();
        let at = |list: &[(Range<usize>, Look)], pos| {
            list.iter().find(|(r, _)| r.contains(&pos)).map(|(_, l)| *l).unwrap_or_default()
        };
        let looks = edges.windows(2).map(|w| {
            let look = line.unwrap_or_default().with(at(&parts, w[0])).with(at(&links, w[0]));
            (w[0]..w[1], look)
        });
        looks.filter(|(_, look)| *look != Look::default()).collect()
    }

    /// A line cut where its look or its link changes; the whole line is covered. `classes` are the links of its logger
    /// classes.
    pub fn spans(&self, text: &str, classes: &[Link]) -> Vec<Span> {
        let bytes: Vec<usize> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
        let mut links = self.links(text);
        let free = |c: &&Link| links.iter().all(|l| c.range().1 <= l.range().0 || l.range().1 <= c.range().0);
        let classes: Vec<_> = classes.iter().filter(free).cloned().collect();
        links.extend(classes);
        let links: Vec<_> = links.into_iter().map(|l| (bytes[l.range().0]..bytes[l.range().1], l)).collect();
        let looks = self.looks(text);
        let mut edges: Vec<usize> = links.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
        edges.extend(looks.iter().flat_map(|(r, _)| [r.start, r.end]));
        edges.extend([0, text.len()]);
        edges.sort_unstable();
        edges.dedup();
        let span = |w: &[usize]| Span {
            range: w[0]..w[1],
            look: looks.iter().find(|(r, _)| r.contains(&w[0])).map(|(_, l)| *l).unwrap_or_default(),
            link: links.iter().find(|(r, _)| r.contains(&w[0])).map(|(_, l)| l.clone()),
        };
        edges.windows(2).map(span).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn look(fg: &str) -> Look {
        Look::new(Some(fg), None, &[])
    }

    #[test]
    fn match_only_rules_lie_over_the_whole_line_and_the_first_one_wins() {
        let re = |s: &str| Regex::new(s).unwrap();
        let rules = Rules {
            looks: vec![
                (re("ERROR"), true, look("red")),
                (re("disk full"), false, look("yellow")),
                (re("full now"), false, look("blue")),
            ],
            links: Vec::new(),
        };
        assert!(rules.looks("all fine").is_empty());
        let text = "ERROR disk full now";
        let looks: Vec<_> = rules.looks(text).into_iter().map(|(r, l)| (&text[r], l.fg.unwrap())).collect();
        assert_eq!(looks, [("ERROR ", NamedColor::Red), ("disk full", NamedColor::Yellow), (" now", NamedColor::Blue)]);
    }

    #[test]
    fn a_plugin_link_gives_way_to_the_apps_own() {
        let rule = LinkRule {
            pattern: Regex::new("[A-Z]+-[0-9]+").unwrap(),
            plugin: "acme".into(),
            command: "open".into(),
            argument: Some("x".into()),
            tooltip: None,
            look: Look::default(),
        };
        let rules = Rules { looks: Vec::new(), links: vec![rule] };
        let links = rules.links("é ABC-12 at https://acme.test/ABC-13");
        assert_eq!(links.iter().map(Link::range).collect::<Vec<_>>(), [(2, 8), (12, 36)]);
        let Link::Plugin { run, .. } = &links[0] else { panic!("{links:?}") };
        let arg: serde_json::Value = serde_json::from_str(run.arg.as_deref().unwrap()).unwrap();
        assert_eq!((&arg["text"], &arg["argument"]), (&"ABC-12".into(), &"x".into()));
    }
}
