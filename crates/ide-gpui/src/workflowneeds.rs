//! `needs:` of a GitHub Actions workflow that can never be met: a job the workflow does not have, and jobs that wait
//! for each other.

use crate::editor::DocView;
use gpui_kit::{Context, Task};
use ide_core::{Diagnostic, Range, Severity};
use ide_language::{YamlDialect, YamlNames};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::Duration;

pub const UNDEFINED: &str = "github-workflow-undefined-needs";
pub const CYCLIC: &str = "github-workflow-cyclic-needs";
const DELAY: Duration = Duration::from_millis(300);
/// Longer files are not checked while typing.
const MAX_TEXT: usize = 1 << 20;

pub fn applies(path: &Path) -> bool {
    let file = |p: &Path, name: &str| p.file_name().is_some_and(|n| n == name);
    path.extension().is_some_and(|e| e == "yml" || e == "yaml")
        && path.parent().is_some_and(|dir| file(dir, "workflows") && dir.parent().is_some_and(|d| file(d, ".github")))
}

#[derive(Debug, Default, PartialEq)]
struct Problems {
    undefined: Vec<Diagnostic>,
    cyclic: Vec<Diagnostic>,
}

fn problem(range: Range, message: String) -> Diagnostic {
    Diagnostic {
        range,
        severity: Severity::Error,
        message,
        source: Some("GitHub Actions".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// The jobs on the shortest way from `from` to `to` along `needs`, both included.
fn way(needs: &[Vec<usize>], from: usize, to: usize) -> Option<Vec<usize>> {
    let (mut before, mut queue) = (HashMap::new(), VecDeque::from([from]));
    let mut seen = HashSet::from([from]);
    while let Some(job) = queue.pop_front() {
        if job == to {
            let mut path = vec![job];
            while let Some(&previous) = before.get(path.last().unwrap()) {
                path.push(previous);
            }
            path.reverse();
            return Some(path);
        }
        for &next in &needs[job] {
            if seen.insert(next) {
                before.insert(next, job);
                queue.push_back(next);
            }
        }
    }
    None
}

fn check(names: &YamlNames) -> Problems {
    let jobs = &names.declarations;
    // GitHub compares job ids without regard to case.
    let by_id: HashMap<String, usize> = jobs.iter().enumerate().map(|(i, j)| (j.name.to_lowercase(), i)).collect();
    let mut out = Problems::default();
    let (mut needs, mut found) = (vec![Vec::new(); jobs.len()], Vec::new());
    for need in &names.references {
        let Some(owner) = jobs.iter().rposition(|j| j.range.start <= need.range.start) else { continue };
        match by_id.get(&need.name.to_lowercase()) {
            Some(&target) => {
                needs[owner].push(target);
                found.push((owner, target, need.range));
            }
            None => {
                let message = crate::locale::message("The workflow has no job '{name}'", "name", &need.name);
                out.undefined.push(problem(need.range, message));
            }
        }
    }
    for (owner, target, range) in found {
        if let Some(back) = way(&needs, target, owner) {
            let cycle: Vec<&str> = std::iter::once(owner).chain(back).map(|i| jobs[i].name.as_str()).collect();
            let message = crate::locale::message("Cyclic job dependency: {cycle}", "cycle", &cycle.join(" → "));
            out.cyclic.push(problem(range, message));
        }
    }
    out
}

/// The problems of `text`; none while its YAML does not parse, as jobs may be missing from the tree then.
fn problems(text: &str) -> Problems {
    if text.len() > MAX_TEXT {
        return Problems::default();
    }
    let yaml = ide_core::LanguageId::new("yaml");
    crate::smartkeys::syntax()
        .with_parsed(&yaml, text, &|| false, |p| {
            (!p.tree.root_node().has_error()).then(|| p.yaml_names(YamlDialect::GithubWorkflow))
        })
        .ok()
        .flatten()
        .map(|names| check(&names))
        .unwrap_or_default()
}

/// Checks the file again once the text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if applies(&view.path) {
        view.workflow_needs = Some(run(now, cx));
    }
}

fn run(now: bool, cx: &mut Context<DocView>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let Ok(text) = this.update(cx, |v, cx| v.text(cx)) else { return };
        let checked = text.clone();
        let found = cx.background_executor().spawn(async move { problems(&checked) }).await;
        this.update(cx, |v, cx| {
            if v.text(cx) != text {
                return;
            }
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| {
                i.publish(path.clone(), UNDEFINED, found.undefined, cx);
                i.publish(path, CYCLIC, found.cyclic, cx);
            });
        })
        .ok();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The undefined names and the cycles of a workflow with these jobs and what each needs.
    fn found(jobs: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
        let mut text = "on: push\njobs:\n".to_owned();
        for (job, needs) in jobs {
            text.push_str(&format!("  {job}:\n    needs: [{needs}]\n    runs-on: x\n"));
        }
        let after = |d: &Diagnostic, mark: &str| d.message.split_once(mark).unwrap().1.trim_matches('\'').to_owned();
        let p = problems(&text);
        (
            p.undefined.iter().map(|d| after(d, "no job ")).collect(),
            p.cyclic.iter().map(|d| after(d, "dependency: ")).collect(),
        )
    }

    #[test]
    fn jobs_the_workflow_does_not_have_are_found() {
        let (missing, cycles) = found(&[("build", ""), ("test", ""), ("deploy", "Build, tests, test")]);
        assert_eq!((missing, cycles), (vec!["tests".to_owned()], vec![]));
        let at = problems("jobs:\n  a:\n    needs: nope\n").undefined[0].range;
        assert_eq!((at.start.line, at.start.col, at.end.col), (2, 11, 15));
    }

    #[test]
    fn jobs_that_wait_for_each_other_are_found() {
        assert_eq!(found(&[("a", "a")]).1, ["a → a"]);
        assert_eq!(found(&[("a", "b"), ("b", "c"), ("c", "a")]).1, ["a → b → c → a", "b → c → a → b", "c → a → b → c"]);
        // `d` waits for a cycle without being in it; `b` and `c` share a dependency.
        assert_eq!(found(&[("a", "b"), ("b", "a"), ("d", "a")]).1.len(), 2);
        assert_eq!(found(&[("a", ""), ("b", "a"), ("c", "a"), ("d", "b, c")]).1, [] as [&str; 0]);
    }

    #[test]
    fn nothing_is_said_about_yaml_that_does_not_parse() {
        assert_eq!(problems("jobs:\n  a:\n    needs: [b\n  b: {\n"), Problems::default());
    }

    #[test]
    fn workflows_are_told_by_their_folder() {
        assert!(applies(Path::new("/r/.github/workflows/ci.yml")));
        assert!(!applies(Path::new("/r/workflows/ci.yml")));
        assert!(!applies(Path::new("/r/.github/dependabot.yml")));
    }
}
