//! The IRB console (View › IRB Console): `bundle exec irb -Ilib` on the project Ruby (`bin/rails console` in a
//! Rails app, plain `irb` without a Gemfile) in a Run tab on a terminal, so IRB's own history and completion work.
//! Restart and Stop are the Run window's. Execute Selection in IRB Console sends the selection, or the caret's line,
//! from a Ruby editor, starting the console first when it is not running; the focus stays in the editor.
use crate::editor::DocView;
use crate::workspace::{ToolId, Workspace};
use gpui_kit::*;
use ide_run::RunConfig;
use std::path::Path;
use std::time::{Duration, Instant};

actions!(irb, [RunIrbConsole, ExecuteSelectionInIrbConsole]);

/// The id of the console's run configuration, which is never saved.
pub const CONFIG_ID: &str = "irb-console";

pub fn console_config(root: &Path) -> RunConfig {
    let bundled = root.join("Gemfile").is_file() || root.join("gems.rb").is_file();
    let (name, command, args): (&str, &str, Vec<String>) = if root.join("bin/rails").is_file() {
        ("Rails Console", "ruby", vec!["bin/rails".into(), "console".into()])
    } else {
        let mut args: Vec<String> = Vec::new();
        if root.join("lib").is_dir() {
            args.push("-Ilib".into());
        }
        if bundled {
            args.splice(0..0, ["exec".to_owned(), "irb".to_owned()]);
            ("IRB Console", "bundle", args)
        } else {
            ("IRB Console", "irb", args)
        }
    };
    let mut config = RunConfig {
        id: CONFIG_ID.into(),
        name: name.into(),
        kind: "ruby".into(),
        command: command.into(),
        args,
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    config.extras.emulate_terminal = true;
    config
}

/// Shows the running console, or starts one.
pub fn open(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    show_or_start(ws, console_config(&root), cx);
}

/// Shows the running console of `config`, or starts one.
pub fn show_or_start(ws: &mut Workspace, config: RunConfig, cx: &mut Context<Workspace>) {
    let run = ws.run_bar().read(cx).run().clone();
    ws.show_tool(ToolId::Run, cx);
    // Starting reads the workspace, which is being updated here.
    cx.defer(move |cx| {
        run.update(cx, |r, cx| {
            if !r.show_running(&config.id, cx) {
                r.start(config, cx);
            }
        })
    });
}

/// Starts the console again (a new IRB) when it runs, as a change of the project Ruby asks.
pub fn restart_if_running(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let run = ws.run_bar().read(cx).run().clone();
    cx.defer(move |cx| {
        run.update(cx, |r, cx| {
            if r.is_running(CONFIG_ID) {
                r.kill_and_restart(console_config(&root), cx);
            }
        })
    });
}

/// The selection of `view`, else the caret's line; `None` when that is blank.
pub fn code_at_caret(text: &str, selection: std::ops::Range<usize>, caret: usize) -> Option<String> {
    let code = if selection.is_empty() {
        let caret = caret.min(text.len());
        let start = text[..caret].rfind('\n').map_or(0, |i| i + 1);
        let end = text[caret..].find('\n').map_or(text.len(), |i| caret + i);
        &text[start..end]
    } else {
        text.get(selection)?
    };
    let code = code.trim_end();
    (!code.trim().is_empty()).then(|| format!("{code}\n"))
}

/// The selection of the active editor, or its caret's line, when the editor's language is `language`.
pub fn editor_code(ws: &Workspace, language: &str, cx: &App) -> Option<String> {
    let view = ws.active_editor(cx)?;
    let v: &DocView = view.read(cx);
    if v.language != language {
        return None;
    }
    let s = v.state.read(cx);
    code_at_caret(&s.text().to_string(), s.selected_range(), s.cursor())
}

/// Execute Selection in IRB Console, from the active Ruby editor.
pub fn execute_selection(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(code) = editor_code(ws, "ruby", cx) else { return };
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    send(ws, console_config(&root), code, false, cx);
}

/// Sends `code` to the console of `config`, starting it first when it is not running. `paste`: the console is ready
/// only once its terminal has bracketed paste on (a line editor), not when it printed something.
pub fn send(ws: &mut Workspace, config: RunConfig, code: String, paste: bool, cx: &mut Context<Workspace>) {
    let run = ws.run_bar().read(cx).run().clone();
    ws.show_tool(ToolId::Run, cx);
    let id = config.id.clone();
    if !run.read(cx).is_running(&id) {
        let run = run.clone();
        cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
    }
    // A console that is starting takes the code once its prompt is shown. Starting can first save the files, so
    // the console is not running yet: the wait ends when it ran and exited, or after a minute.
    let end = Instant::now() + Duration::from_secs(60);
    cx.spawn(async move |_, cx| {
        let mut started = false;
        loop {
            let ready = run.update(cx, |r, cx| if paste { r.paste_ready_tab(&id, cx) } else { r.ready_tab(&id, cx) });
            if let Some(tab) = ready {
                run.update(cx, |r, cx| {
                    r.show_running(&id, cx);
                    r.send_input(tab, code, cx)
                });
                return;
            }
            let running = run.update(cx, |r, _| r.is_running(&id));
            if Instant::now() > end || (started && !running) {
                return;
            }
            started |= running;
            cx.background_executor().timer(Duration::from_millis(100)).await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{code_at_caret, console_config};
    use core::prelude::v1::test;

    #[test]
    fn the_selection_or_the_caret_line_is_sent() {
        let text = "a = 1\nputs a\n\nb";
        assert_eq!(code_at_caret(text, 0..0, 8).as_deref(), Some("puts a\n"));
        assert_eq!(code_at_caret(text, 0..12, 3).as_deref(), Some("a = 1\nputs a\n"));
        assert_eq!(code_at_caret(text, 13..13, 13), None);
        assert_eq!(code_at_caret(text, 14..14, 14).as_deref(), Some("b\n"));
    }

    #[test]
    fn the_console_runs_irb_through_bundler_or_the_rails_console() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("lib")).unwrap();
        let plain = console_config(dir.path());
        assert_eq!((plain.command.as_str(), plain.args.as_slice()), ("irb", &["-Ilib".to_owned()][..]));
        assert!(plain.extras.emulate_terminal && !plain.is_test);
        std::fs::write(dir.path().join("Gemfile"), "").unwrap();
        assert_eq!(console_config(dir.path()).args, ["exec", "irb", "-Ilib"]);
        std::fs::create_dir(dir.path().join("bin")).unwrap();
        std::fs::write(dir.path().join("bin/rails"), "").unwrap();
        let rails = console_config(dir.path());
        assert_eq!((rails.name.as_str(), rails.command.as_str()), ("Rails Console", "ruby"));
        assert_eq!(rails.args, ["bin/rails", "console"]);
    }
}
