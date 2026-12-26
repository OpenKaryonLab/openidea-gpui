//! `#123`, `group/project#123` and `!45` in commit messages as links to the project's GitLab
//! (the server and project of the account that serves a remote); hovering one shows its title.

use super::GitLab;
use crate::theme::{self, metrics};
use gpui_kit::*;
use ide_gitlab::{RefKind, Reference, Titled};
use ide_host::gitlab::ProjectKey;
use std::collections::{HashMap, HashSet};

/// The account and project link the reference was shown under, then the referenced project,
/// kind and number: the same `team/app#4` on another instance or account is another entry.
type Key = (ProjectKey, String, RefKind, u64);

/// Titles of issues and merge requests, read when a link is first hovered.
#[derive(Default)]
pub struct RefTitles {
    found: HashMap<Key, Result<Titled, String>>,
    pending: HashSet<Key>,
    tasks: Vec<Task<()>>,
}

impl RefTitles {
    pub fn get(&self, key: &Key) -> Option<&Result<Titled, String>> {
        self.found.get(key)
    }

    fn want(&mut self, gitlab: &Entity<GitLab>, key: Key, cx: &mut Context<Self>) {
        if self.found.contains_key(&key) || !self.pending.insert(key.clone()) {
            return;
        }
        let (shown, project, kind, iid) = key.clone();
        let task = gitlab.read(cx).with_project_as(cx, shown, move |client, _| async move {
            match kind {
                RefKind::Issue => client.issue(&project, iid).await,
                RefKind::MergeRequest => client.merge_request_title(&project, iid).await,
            }
        });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&key);
                this.found.insert(key, result.map_err(|e| e.message));
                cx.notify();
            })
            .ok();
        }));
    }
}

/// A found reference with where it leads.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub reference: Reference,
    pub project: String,
    pub url: String,
}

/// The references of `text` as links into `server`/`own`.
pub fn links(text: &str, server: &str, own: &str) -> Vec<Link> {
    ide_gitlab::find_references(text)
        .into_iter()
        .map(|r| Link {
            project: ide_gitlab::reference_project(own, &r),
            url: ide_gitlab::reference_url(server, own, &r),
            reference: r,
        })
        .collect()
}

struct RefTooltip {
    titles: Entity<RefTitles>,
    key: Key,
    label: SharedString,
    _subscription: Subscription,
}

impl Render for RefTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (title, detail) = match self.titles.read(cx).get(&self.key) {
            Some(Ok(t)) => (t.title.clone(), (!t.state.is_empty()).then(|| super::status_label(&t.state))),
            Some(Err(e)) => (self.label.to_string(), Some(e.clone())),
            None => (self.label.to_string(), Some("Loading\u{2026}".to_owned())),
        };
        div()
            .debug_selector(|| "gitlab-ref-tooltip".to_owned())
            .max_w(px(420.))
            .px(px(8.))
            .py(px(4.))
            .bg(p.tooltip_bg)
            .text_color(p.tooltip_fg)
            .border_1()
            .border_color(p.tooltip_border)
            .rounded(metrics::TOOLTIP_RADIUS)
            .text_size(metrics::fs_small())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .children(detail.map(|d| div().opacity(0.8).child(d)))
    }
}

/// `text` with its references as links, and the Issue Navigation links of `issue_links` beside them
/// (a GitLab reference wins an overlap); without an account serving a remote, the Issue Navigation ones only.
pub fn linked_text(
    id: impl Into<ElementId>,
    text: String,
    gitlab: &Entity<GitLab>,
    issue_links: &[ide_core::workflow_settings::IssueLink],
    cx: &App,
) -> AnyElement {
    let Some(link) = gitlab.read(cx).link.as_ref() else {
        return crate::issuelinks::linked_text(id, text, issue_links, cx);
    };
    let found = links(&text, &link.account.server, &link.project);
    if found.is_empty() {
        return crate::issuelinks::linked_text(id, text, issue_links, cx);
    }
    let p = theme::palette(cx);
    let style = HighlightStyle {
        color: Some(p.link),
        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(p.link), wavy: false }),
        ..Default::default()
    };
    let own: Vec<_> = found.iter().map(|l| (l.reference.range.clone(), l.url.clone())).collect();
    let all = crate::issuelinks::beside(&text, own, issue_links);
    let ranges: Vec<_> = all.iter().map(|(r, _)| r.clone()).collect();
    let styled = StyledText::new(text.clone()).with_highlights(ranges.iter().map(|r| (r.clone(), style)));
    let urls: Vec<String> = all.into_iter().map(|(_, u)| u).collect();
    let shown = link.key();
    let (gitlab, titles) = (gitlab.clone(), gitlab.read(cx).titles.clone());
    InteractiveText::new(id, styled)
        .on_click(ranges, move |i, window, cx| {
            if let Some(url) = urls.get(i) {
                gpui_kit::component::open_link(url, window, cx);
            }
        })
        .tooltip(move |at, _, cx| {
            let link = found.iter().find(|l| l.reference.range.contains(&at))?;
            let key = (shown.clone(), link.project.clone(), link.reference.kind, link.reference.iid);
            titles.update(cx, |t, cx| t.want(&gitlab, key.clone(), cx));
            let label: SharedString = text[link.reference.range.clone()].to_owned().into();
            let titles = titles.clone();
            Some(
                cx.new(|cx| RefTooltip {
                    _subscription: cx.observe(&titles, |_, _, cx| cx.notify()),
                    titles,
                    key,
                    label,
                })
                .into(),
            )
        })
        .into_any_element()
}

/// The references of a message being written, as a row of links under it; none when the message
/// has none or no account serves a remote.
pub fn reference_row(id: &'static str, message: &str, gitlab: &Entity<GitLab>, cx: &App) -> Option<AnyElement> {
    gitlab.read(cx).link.as_ref()?;
    let found = ide_gitlab::find_references(message);
    if found.is_empty() {
        return None;
    }
    let mut seen = HashSet::new();
    let names: Vec<&str> = found.iter().map(|r| &message[r.range.clone()]).filter(|name| seen.insert(*name)).collect();
    let p = theme::palette(cx);
    Some(
        div()
            .debug_selector(move || id.to_owned())
            .flex()
            .flex_row()
            .gap(px(6.))
            .text_size(metrics::fs_small())
            .text_color(p.fg_muted)
            .child("References:")
            .child(div().debug_selector(move || format!("{id}-links")).min_w_0().truncate().child(linked_text(
                id,
                names.join("  "),
                gitlab,
                &[],
                cx,
            )))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::links;

    #[test]
    fn references_link_to_their_project() {
        let text = "Fix #12, see !4 and other/lib#7, sibling#3";
        let found: Vec<(String, String)> = links(text, "https://gitlab.example.com/", "group/app")
            .into_iter()
            .map(|l| (text[l.reference.range].to_owned(), l.url))
            .collect();
        assert_eq!(
            found,
            [
                ("#12".to_owned(), "https://gitlab.example.com/group/app/-/issues/12".to_owned()),
                ("!4".to_owned(), "https://gitlab.example.com/group/app/-/merge_requests/4".to_owned()),
                ("other/lib#7".to_owned(), "https://gitlab.example.com/other/lib/-/issues/7".to_owned()),
                ("sibling#3".to_owned(), "https://gitlab.example.com/group/sibling/-/issues/3".to_owned()),
            ]
        );
    }
}
