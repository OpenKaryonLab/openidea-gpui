//! Export as Markdown… (`exportMarkdown.ts`): a task's conversation as a Markdown file: its title, agent, model and
//! branch, the prompts and attachments, the agent's replies, answered questions, errors, and a line per tool call.
//! Thoughts, notices, plans and tool output are left out.

use super::{AgentPanel, organize};
use crate::prompt::Level;
use gpui_kit::*;
use ide_agent::{AgentEntry, AgentQuestion, AgentSubagentStatus, AgentTask, AgentToolDiff, AgentToolStatus};
use ide_host::ops;
use std::collections::HashSet;
use std::path::Path;

/// Longest text of a tool call's line, in characters.
const TOOL_LINE: usize = 160;
/// Longest suggested file name without its extension, in characters.
const FILE_STEM: usize = 80;

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncated(text: String) -> String {
    if text.chars().count() <= TOOL_LINE {
        return text;
    }
    format!("{}\u{2026}", text.chars().take(TOOL_LINE - 1).collect::<String>().trim_end())
}

/// `text` as an inline code span, whatever backticks it has.
fn code(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// The fence a line opens or closes with: its character, length and what follows it.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let start = line.trim_start_matches(' ');
    let mark = start.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = start.trim_start_matches(mark);
    let len = start.len() - rest.len();
    (line.len() - start.len() <= 3 && len >= 3).then_some((mark, len, rest))
}

/// `text` trimmed, with a code block an interrupted reply left open closed, so it does not swallow what follows.
fn body(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").trim().to_owned();
    let mut open: Option<(char, usize)> = None;
    for line in text.split('\n') {
        match (open, fence(line)) {
            (None, Some((mark, len, rest))) if mark == '~' || !rest.contains('`') => open = Some((mark, len)),
            (Some((mark, len)), Some((m, l, rest))) if m == mark && l >= len && rest.trim().is_empty() => open = None,
            _ => {}
        }
    }
    match open {
        Some((mark, len)) => format!("{text}\n{}", mark.to_string().repeat(len)),
        None => text,
    }
}

fn quote(label: &str, text: &str) -> String {
    let text = body(text);
    let mut lines = text.split('\n');
    let mut out = format!("> **{label}:** {}", lines.next().unwrap_or_default());
    for line in lines {
        out.push_str(if line.is_empty() { "\n>" } else { "\n> " });
        out.push_str(line);
    }
    out
}

/// `text` with paths in the task's folder made relative to it.
fn short(cwd: &str, text: &str) -> String {
    let cwd = cwd.trim_end_matches(['/', '\\']);
    if cwd.is_empty() {
        return text.to_owned();
    }
    text.replace(&format!("{cwd}/"), "").replace(&format!("{cwd}\\"), "")
}

fn location(cwd: &str, path: &str) -> String {
    let path = single_line(path);
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return path;
    }
    if Path::new(trimmed) == Path::new(cwd) { ".".to_owned() } else { short(cwd, trimmed) }
}

/// A command that first changes the folder (`cd dir && …`): that folder, and the rest.
fn leading_cd(command: &str) -> (Option<String>, &str) {
    let split = || {
        let (dir, rest) = command.trim_start().strip_prefix("cd ")?.split_once("&&")?;
        let dir = dir.trim();
        let bare = ['"', '\''].iter().find_map(|q| dir.strip_prefix(*q)?.strip_suffix(*q));
        let plain = !dir.contains([' ', ';', '|', '"', '\'', '$', '`']);
        Some((bare.or(plain.then_some(dir))?.to_owned(), rest.trim()))
    };
    split().map_or((None, command), |(dir, rest)| (Some(dir), rest))
}

fn diff_text(cwd: &str, diff: &AgentToolDiff) -> String {
    let mut counts = Vec::new();
    if diff.added > 0 {
        counts.push(format!("+{}", diff.added));
    }
    if diff.removed > 0 {
        counts.push(format!("-{}", diff.removed));
    }
    let path = code(&location(cwd, &diff.path.0.to_string_lossy()));
    if counts.is_empty() { path } else { format!("{path} ({})", counts.join(" / ")) }
}

/// One tool call as a single line, without its bullet; `None` for another entry.
fn tool_line(cwd: &str, entry: &AgentEntry) -> Option<String> {
    let AgentEntry::Tool { title, kind, status, diffs, locations, command, compaction, .. } = entry else {
        return None;
    };
    if let Some(compaction) = compaction {
        let (text, detail) = super::rows::compaction_text(*status, compaction);
        return Some(detail.map_or_else(|| text.to_owned(), |detail| format!("{text} ({detail})")));
    }
    let failed = if *status == AgentToolStatus::Failed { " (failed)" } else { "" };
    if !diffs.is_empty() {
        let verb = if kind == "delete" { "Delete" } else { "Edit" };
        let files: Vec<_> = diffs.iter().map(|d| diff_text(cwd, d)).collect();
        return Some(format!("{verb} {}{failed}", files.join(", ")));
    }
    if let Some(command) = command.as_deref().map(str::trim).filter(|c| kind == "execute" && !c.is_empty()) {
        let (dir, rest) = leading_cd(command);
        let run = code(&truncated(single_line(&short(cwd, rest))));
        let dir = dir.map(|d| location(cwd, &d)).filter(|d| d != ".");
        let place = dir.map(|d| format!(" (in {})", code(&d))).unwrap_or_default();
        return Some(format!("Run {run}{place}{failed}"));
    }
    let text = truncated(single_line(&short(cwd, if title.trim().is_empty() { kind } else { title })));
    let shown: Vec<_> = locations.iter().map(|l| location(cwd, &l.0.to_string_lossy())).collect();
    let named = shown.iter().any(|l| text.contains(l.as_str()) || text.contains(l.rsplit(['/', '\\']).next().unwrap()));
    Some(match shown.first() {
        Some(first) if !named => {
            let more = if shown.len() > 1 { format!(" (+{} more)", shown.len() - 1) } else { String::new() };
            format!("{text} {}{more}{failed}", code(first))
        }
        _ => format!("{text}{failed}"),
    })
}

/// The replies to non-blocking questions a message carries: the id, question and answer of each.
fn question_replies(text: &str) -> Option<Vec<[String; 3]>> {
    let json = text
        .trim()
        .strip_prefix("<send_user_message_question_reply>")?
        .strip_suffix("</send_user_message_question_reply>")?;
    let replies: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    let field = |r: &serde_json::Value, key: &str| r.get(key).and_then(|v| v.as_str()).map(str::to_owned);
    replies
        .iter()
        .map(|r| Some([field(r, "questionItemId")?, field(r, "question")?, field(r, "answer")?]))
        .collect::<Option<Vec<_>>>()
        .filter(|r| !r.is_empty())
}

/// Answered questions (or a form called `title`) with the answer.
fn answered(cwd: &str, title: &str, questions: &[AgentQuestion], answer: &str) -> String {
    let asked: Vec<_> = questions.iter().map(|q| single_line(&short(cwd, &q.question))).collect();
    let mut answer = answer;
    let question = match (asked.as_slice(), questions) {
        ([one], [q]) => {
            answer = answer.strip_prefix(&q.question).and_then(|a| a.strip_prefix(": ")).unwrap_or(answer);
            quote("Question", one)
        }
        ([], _) => quote("Question", &single_line(&short(cwd, title))),
        (many, _) => {
            let list: Vec<_> = many.iter().enumerate().map(|(i, q)| format!("> {}. {q}", i + 1)).collect();
            format!("> **Questions:**\n{}", list.join("\n"))
        }
    };
    format!("{question}\n>\n{}", quote("Answer", answer))
}

/// The conversation `entries` of `task` with the agent called `agent`; `None` when there is nothing to export.
pub fn conversation_markdown(task: &AgentTask, agent: &str, entries: &[AgentEntry]) -> Option<String> {
    let cwd = task.cwd.0.to_string_lossy();
    // An answered question is followed by the message that carried its answer.
    let known: HashSet<&str> = entries
        .iter()
        .filter_map(|e| match e {
            AgentEntry::Question { questions, chosen: Some(chosen), .. } if chosen != "Skipped" => Some(questions),
            _ => None,
        })
        .flatten()
        .filter_map(|q| q.answer_key.as_deref())
        .collect();
    let mut blocks: Vec<String> = Vec::new();
    // Whether the agent spoke last, and whether the last block is a list of its tool calls.
    let (mut speaking, mut listing) = (false, false);
    for entry in entries {
        let (text, bullet) = match entry {
            AgentEntry::User { text, attachments, images, recovery: None, .. } => {
                let text = match question_replies(text) {
                    Some(replies) if replies.iter().all(|[id, ..]| known.contains(id.as_str())) => continue,
                    Some(replies) => {
                        replies.iter().map(|[_, q, a]| format!("{q}\n{a}")).collect::<Vec<_>>().join("\n\n")
                    }
                    None => body(text),
                };
                let mut files: Vec<_> = attachments.iter().filter(|a| !a.trim().is_empty()).cloned().collect();
                if files.is_empty() {
                    files = images.iter().map(|i| i.name.clone().unwrap_or_else(|| "image".into())).collect();
                }
                if text.is_empty() && files.is_empty() {
                    continue;
                }
                blocks.push("## You".into());
                if !text.is_empty() {
                    blocks.push(text);
                }
                if !files.is_empty() {
                    let files: Vec<_> = files.iter().map(|f| code(&single_line(f))).collect();
                    blocks.push(format!("_Attachments: {}_", files.join(", ")));
                }
                (speaking, listing) = (false, false);
                continue;
            }
            AgentEntry::Message { incoming: true, text } if !text.trim().is_empty() => {
                blocks.extend(["## Message".into(), body(text)]);
                (speaking, listing) = (false, false);
                continue;
            }
            AgentEntry::Agent { text, .. } | AgentEntry::Message { text, .. } => (body(text), false),
            AgentEntry::Tool { .. } => (tool_line(&cwd, entry).unwrap_or_default(), true),
            AgentEntry::Subagent { title, description, tools, status, .. } => {
                let mut details = Vec::new();
                if *tools > 0 {
                    details.push(format!("{tools} {}", if *tools == 1 { "tool" } else { "tools" }));
                }
                match status {
                    AgentSubagentStatus::Failed => details.push("failed".into()),
                    AgentSubagentStatus::Cancelled => details.push("cancelled".into()),
                    _ => {}
                }
                let title = truncated(single_line(title.as_deref().or(description.as_deref()).unwrap_or("Subagent")));
                let details = if details.is_empty() { String::new() } else { format!(" ({})", details.join(", ")) };
                (format!("Subagent: {title}{details}"), true)
            }
            AgentEntry::Question { title, questions, chosen: Some(chosen), .. } => {
                (answered(&cwd, title, questions, chosen), false)
            }
            AgentEntry::Permission { title, questions, form, options, chosen: Some(chosen), .. }
                if form.is_some() || !questions.is_empty() =>
            {
                let declined = options.iter().any(|o| o.name == *chosen && o.kind.starts_with("reject"));
                (answered(&cwd, title, questions, if declined { "Declined" } else { chosen }), false)
            }
            AgentEntry::Error { message, warning } if !message.trim().is_empty() => {
                (quote(if *warning { "Warning" } else { "Error" }, message), false)
            }
            _ => continue,
        };
        if text.is_empty() {
            continue;
        }
        if !speaking {
            blocks.push(format!("## {agent}"));
        }
        match blocks.last_mut() {
            Some(last) if bullet && listing => last.push_str(&format!("\n- {text}")),
            _ => blocks.push(if bullet { format!("- {text}") } else { text }),
        }
        (speaking, listing) = (true, bullet);
    }
    if blocks.is_empty() {
        return None;
    }
    let mut head = format!("# {}\n\n- **Agent:** {agent}", single_line(organize::display_title(task)));
    let configured = task.config.iter().find(|o| o.category.as_deref() == Some("model"));
    let model = configured
        .and_then(|o| o.values.iter().find(|v| Some(&v.value) == o.current.as_ref()).map(|v| v.name.clone()))
        .or_else(|| task.model.clone());
    if let Some(model) = model {
        head.push_str(&format!("\n- **Model:** {}", single_line(&model)));
    }
    if let Some(branch) = &task.branch {
        head.push_str(&format!("\n- **Branch:** {}", single_line(branch)));
    }
    Some(format!("{head}\n\n{}\n", blocks.join("\n\n")))
}

/// A file name for a conversation called `title` that every system takes.
pub fn export_name(title: &str) -> String {
    let title = title.trim();
    let title = title.strip_suffix(".md").or_else(|| title.strip_suffix(".MD")).unwrap_or(title);
    let mut stem = String::new();
    for c in title.chars() {
        let c = if c.is_control() || "/\\:*?\"<>|".contains(c) { '-' } else { c };
        if !(c == '-' && stem.ends_with('-') || c.is_whitespace() && stem.ends_with(' ')) {
            stem.push(if c.is_whitespace() { ' ' } else { c });
        }
    }
    let edge = |c: char| c.is_whitespace() || c == '.' || c == '-';
    let stem: String = stem.trim_matches(edge).chars().take(FILE_STEM).collect();
    let stem = stem.trim_end_matches(edge);
    let (base, rest) = stem.split_at(stem.find([' ', '.']).unwrap_or(stem.len()));
    let name = base.to_ascii_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|p| name.strip_prefix(p).is_some_and(|n| n.len() == 1 && n != "0"));
    let reserved = numbered || ["CON", "PRN", "AUX", "NUL"].contains(&name.as_str());
    match stem {
        "" => "conversation.md".to_owned(),
        _ if reserved && !rest.starts_with(' ') => format!("{base}-chat{rest}.md"),
        _ => format!("{stem}.md"),
    }
}

impl AgentPanel {
    /// Asks for a file and writes the conversation of `task` there as Markdown.
    pub fn export_markdown(&mut self, task: &str, cx: &mut Context<Self>) {
        let id = task.to_owned();
        let call =
            self.backend.call(cx, move |host, w| async move { ops::agent::agent_entries(&host, &w, id, None).await });
        let id = task.to_owned();
        self.after(
            call,
            move |this, entries, cx| {
                let Some(task) = this.task(&id) else { return };
                let agent =
                    this.providers.iter().find(|p| p.id == task.provider).map_or(&task.provider, |p| &p.name).clone();
                let Some(text) = conversation_markdown(task, &agent, &entries) else {
                    let empty = crate::locale::text("This task has no messages to export").to_string();
                    this.overlay.update(cx, |o, cx| o.notify_with(Level::Info, empty, Vec::new(), cx));
                    return;
                };
                let name = export_name(organize::display_title(task));
                let dir = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
                let asked = cx.prompt_for_new_path(&dir, Some(&name));
                cx.spawn(async move |this, cx| {
                    let Ok(Ok(Some(path))) = asked.await else { return };
                    let target = path.clone();
                    let written = cx.background_spawn(async move { std::fs::write(target, text) }).await;
                    this.update(cx, |this, cx| {
                        let (level, text) = match written {
                            Ok(()) => {
                                let path = path.display().to_string();
                                (Level::Info, crate::locale::message("Conversation exported to {path}", "path", &path))
                            }
                            Err(e) => {
                                let e = e.to_string();
                                (Level::Error, crate::locale::message("Cannot export the conversation: {e}", "e", &e))
                            }
                        };
                        this.overlay.update(cx, |o, cx| o.notify_with(level, text, Vec::new(), cx));
                    })
                    .ok();
                })
                .detach();
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::{Value, json};

    fn task(more: Value) -> AgentTask {
        let mut task = json!({
            "id": "t", "title": "Fix login redirect loop", "provider": "claude", "status": "ready", "isolation": "local",
            "model": "sonnet", "cwd": "/work/acme", "branch": "fix/login", "base": null, "baseCommit": null,
            "error": null, "createdMs": 0.0, "updatedMs": 0.0, "config": [], "commands": [], "usage": null, "queue": [],
        });
        task.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(task).unwrap()
    }

    fn entries(list: Value) -> Vec<AgentEntry> {
        serde_json::from_value(list).unwrap()
    }

    fn tool(more: Value) -> AgentEntry {
        let mut entry = json!({
            "type": "tool", "id": "c", "title": "Tool", "kind": "other", "status": "completed", "locations": [],
            "output": null, "diffs": [],
        });
        entry.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(entry).unwrap()
    }

    #[test]
    fn names_are_ones_every_system_takes() {
        let long = "a".repeat(120);
        for (title, name) in [
            ("Fix login redirect loop", "Fix login redirect loop.md"),
            ("Review src/auth: \"cookies\"? | *fix*", "Review src-auth- -cookies- - -fix.md"),
            ("Update README.md", "Update README.md"),
            ("   ...   ", "conversation.md"),
            ("CON", "CON-chat.md"),
            ("nul.ts", "nul-chat.ts.md"),
            ("Console", "Console.md"),
            (&long, &format!("{}.md", "a".repeat(80))),
        ] {
            assert_eq!(export_name(title), name);
        }
    }

    #[test]
    fn a_tool_call_is_one_line() {
        let line = |more: Value| tool_line("/work/acme", &tool(more)).unwrap();
        let edit = json!({"kind": "edit", "diffs": [{"path": "/work/acme/src/a.ts", "added": 4, "removed": 1}]});
        assert_eq!(line(edit), "Edit `src/a.ts` (+4 / -1)");
        let gone = json!({"kind": "delete", "status": "failed",
            "diffs": [{"path": "/work/acme/old.ts", "added": 0, "removed": 12}]});
        assert_eq!(line(gone), "Delete `old.ts` (-12) (failed)");
        let run = |command: &str| line(json!({"kind": "execute", "title": "Run", "command": command}));
        assert_eq!(run("cd /work/acme && pnpm test"), "Run `pnpm test`");
        assert_eq!(run("cd /work/acme/web && echo `date`"), "Run `` echo `date` `` (in `web`)");
        assert_eq!(run("echo one\necho two"), "Run `echo one echo two`");
        assert_eq!(run("cat a && cat b"), "Run `cat a && cat b`");
        let read = json!({"title": "Read", "locations": ["/work/acme/src/a.ts", "/work/acme/src/b.ts"]});
        assert_eq!(line(read), "Read `src/a.ts` (+1 more)");
        let named = json!({"title": "Read /work/acme/src/a.ts", "locations": ["/work/acme/src/a.ts"]});
        assert_eq!(line(named), "Read src/a.ts");
        assert_eq!(line(json!({"title": "Search", "locations": ["/work/acme/"]})), "Search `.`");
        assert_eq!(line(json!({"title": "x".repeat(200)})).chars().count(), TOOL_LINE);
    }

    #[test]
    fn a_conversation_reads_as_a_document() {
        let list = entries(json!([
            {"type": "user", "text": "Fix the loop.\r\nCookies too.", "attachments": ["src/a.ts"]},
            {"type": "thought", "text": "Hidden reasoning"},
            {"type": "permission", "id": 1, "title": "Allow pnpm test", "options": [], "chosen": "Allow"},
            {"type": "tool", "id": "1", "title": "Read /work/acme/src/a.ts", "kind": "read", "status": "completed",
             "locations": ["/work/acme/src/a.ts"], "output": "file contents", "diffs": []},
            {"type": "tool", "id": "2", "title": "Edit", "kind": "edit", "status": "completed", "locations": [],
             "output": null, "diffs": [{"path": "/work/acme/src/a.ts", "added": 4, "removed": 1}]},
            {"type": "agent", "text": "Partly:\n```ts\nconst x = 1;"},
            {"type": "user", "text": "Go on.", "attachments": []},
            {"type": "subagent", "id": "s", "title": "Audit cookies", "description": null, "status": "failed",
             "error": null, "prompt": null, "reply": null, "tools": 3, "activity": null, "startedMs": 0.0,
             "endedMs": null, "cancellable": false},
            {"type": "error", "message": "Line 1\nLine 2"},
        ]));
        let expected = "# Fix login redirect loop\n\n- **Agent:** Claude Code\n- **Model:** sonnet\n\
            - **Branch:** fix/login\n\n## You\n\nFix the loop.\nCookies too.\n\n_Attachments: `src/a.ts`_\n\n\
            ## Claude Code\n\n- Read src/a.ts\n- Edit `src/a.ts` (+4 / -1)\n\n\
            Partly:\n```ts\nconst x = 1;\n```\n\n## You\n\nGo on.\n\n## Claude Code\n\n\
            - Subagent: Audit cookies (3 tools, failed)\n\n> **Error:** Line 1\n> Line 2\n";
        assert_eq!(conversation_markdown(&task(json!({})), "Claude Code", &list).unwrap(), expected);
        let hidden = entries(json!([{"type": "thought", "text": "Hidden reasoning"}]));
        assert_eq!(conversation_markdown(&task(json!({})), "Claude Code", &hidden), None);
    }

    #[test]
    fn answered_questions_are_told_once() {
        let reply = |id: &str, q: &str, a: &str| {
            let reply = json!([{"questionItemId": id, "question": q, "answer": a}]);
            format!("<send_user_message_question_reply>\n{reply}\n</send_user_message_question_reply>")
        };
        let asked = |q: &str| json!([{"answerKey": "k", "question": q, "options": []}]);
        let list = entries(json!([
            {"type": "question", "id": "q", "title": "", "questions": asked("Which format?"),
             "chosen": "Which format?: Markdown"},
            {"type": "user", "text": reply("k", "Which format?", "Markdown"), "attachments": []},
            {"type": "user", "text": reply("orphan", "Keep it?", "Yes"), "attachments": []},
            {"type": "permission", "id": 2, "title": "Ask", "options": [],
             "questions": [{"question": "Which database?", "options": []}, {"question": "Which disk?", "options": []}],
             "chosen": "Postgres; SSD"},
            {"type": "permission", "id": 3, "title": "Open question", "options": [], "questions": asked("Unanswered?"),
             "chosen": null},
        ]));
        let text = conversation_markdown(&task(json!({"model": null, "branch": null})), "Codex", &list).unwrap();
        assert!(text.contains("> **Question:** Which format?\n>\n> **Answer:** Markdown\n"), "{text}");
        assert_eq!(text.matches("Which format?").count(), 1, "{text}");
        assert!(text.contains("## You\n\nKeep it?\nYes"), "{text}");
        let many = "> **Questions:**\n> 1. Which database?\n> 2. Which disk?\n>\n> **Answer:** Postgres; SSD";
        assert!(text.contains(many), "{text}");
        assert!(!text.contains("Unanswered?") && !text.contains("send_user_message"), "{text}");
    }
}
