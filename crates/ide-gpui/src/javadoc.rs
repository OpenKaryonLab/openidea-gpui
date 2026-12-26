//! Tools › Generate Javadoc…: builds a Java module, runs its JDK's `javadoc` on the module's sources in the Run window
//! and opens the pages it wrote. The choices are kept per project.

use crate::dialog;
use crate::jshell::{jdk_hint, no_tool};
use crate::jvmmodules::{self, JvmModule};
use crate::locale::{message, text};
use crate::prompt::Level;
use crate::theme;
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::*;
use ide_core::{IdeError, IdeResult, RequestId};
use ide_host::ops;
use ide_host::ops::java::{JavadocLaunch, JavadocRequest};
use ide_run::{BuildPolicy, RunConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

actions!(javadoc, [GenerateJavadoc]);

/// The members to document, from the fewest to the most: `javadoc`'s options of the same names and their labels.
pub const VISIBILITIES: [(&str, &str); 4] =
    [("public", "Public"), ("protected", "Protected"), ("package", "Package"), ("private", "Private")];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub output: String,
    pub visibility: String,
    pub tests: bool,
    /// More `javadoc` options, as typed.
    pub args: String,
    pub open: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { output: String::new(), visibility: "protected".into(), tests: false, args: String::new(), open: true }
    }
}

const OPTIONS_KEY: &str = "javadoc-options";

/// The options the project's documentation was last generated with.
pub fn load_options(data: &Path, root: &Path) -> Options {
    let mut all: BTreeMap<String, Options> = crate::session::ui_load(data, OPTIONS_KEY).unwrap_or_default();
    let mut options = all.remove(&root.display().to_string()).unwrap_or_default();
    if !VISIBILITIES.iter().any(|(v, _)| *v == options.visibility) {
        options.visibility = Options::default().visibility;
    }
    options
}

fn store_options(data: &Path, root: &Path, options: &Options) {
    let mut all: BTreeMap<String, Options> = crate::session::ui_load(data, OPTIONS_KEY).unwrap_or_default();
    all.insert(root.display().to_string(), options.clone());
    crate::session::ui_store(data, OPTIONS_KEY, &all);
}

pub enum JavadocEvent {
    Close,
    Generate(JvmModule, Options),
}

pub struct JavadocDialog {
    modules: Vec<JvmModule>,
    module: usize,
    options: Options,
    output: Entity<InputState>,
    args: Entity<InputState>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<JavadocEvent> for JavadocDialog {}

impl JavadocDialog {
    fn new(
        modules: Vec<JvmModule>,
        module: Option<JvmModule>,
        options: Options,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let output = cx.new(|cx| InputState::new(window, cx).default_value(options.output.clone()));
        let args =
            cx.new(|cx| InputState::new(window, cx).placeholder("-Xdoclint:none").default_value(options.args.clone()));
        let subscriptions = [&output, &args]
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => this.submit(cx),
                    _ => {}
                })
            })
            .into();
        let module = modules.iter().position(|m| Some(m) == module.as_ref()).unwrap_or(0);
        Self { modules, module, options, output, args, focus: cx.focus_handle(), _subscriptions: subscriptions }
    }

    pub fn output(&self) -> &Entity<InputState> {
        &self.output
    }

    pub fn module(&self) -> &JvmModule {
        &self.modules[self.module]
    }

    /// The choices as OK takes them.
    pub fn options(&self, cx: &App) -> Options {
        Options {
            output: self.output.read(cx).value().trim().to_owned(),
            args: self.args.read(cx).value().trim().to_owned(),
            ..self.options.clone()
        }
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        let options = self.options(cx);
        if !options.output.is_empty() {
            cx.emit(JavadocEvent::Generate(self.module().clone(), options));
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(text("Choose").to_string().into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(dir) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| {
                    let dir = dir.display().to_string();
                    this.output.update(cx, |i, cx| i.set_value(dir, window, cx));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// A drop-down of `choices` showing the one at `current`.
    fn choice(
        id: &'static str,
        choices: Vec<SharedString>,
        current: usize,
        set: fn(&mut Self, usize),
        cx: &Context<Self>,
    ) -> AnyElement {
        let view = cx.weak_entity();
        Button::new(id)
            .debug_selector(move || id.into())
            .label(choices.get(current).cloned().unwrap_or_default())
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (i, label) in choices.iter().enumerate() {
                    let view = view.clone();
                    let item = PopupMenuItem::new(label.clone()).checked(i == current).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            set(this, i);
                            cx.notify();
                        })
                        .ok();
                    });
                    menu = menu.item(item);
                }
                menu
            })
            .into_any_element()
    }
}

impl Render for JavadocDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(150.)).flex_none().text_color(p.fg_muted).child(text(label)))
                .child(div().flex_1().min_w_0().child(control))
        };
        let modules = self
            .modules
            .iter()
            .map(|m| match m.dir.as_str() {
                "" => m.name.clone().into(),
                dir if dir == m.name => m.name.clone().into(),
                dir => format!("{} ({dir})", m.name).into(),
            })
            .collect();
        let visibility = VISIBILITIES.iter().position(|(v, _)| *v == self.options.visibility).unwrap_or(1);
        let labels = VISIBILITIES.iter().map(|(_, label)| text(label)).collect();
        let browse = Button::new("javadoc-browse")
            .small()
            .label(text("Browse\u{2026}"))
            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx)));
        let output = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w_0().child(Input::new(&self.output).small()))
            .child(browse)
            .into_any_element();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Module", Self::choice("javadoc-module", modules, self.module, |this, i| this.module = i, cx)))
            .child(row("Output directory", output))
            .child(row(
                "Visibility level",
                Self::choice(
                    "javadoc-visibility",
                    labels,
                    visibility,
                    |this, i| this.options.visibility = VISIBILITIES[i].0.to_owned(),
                    cx,
                ),
            ))
            .child(row("Additional arguments", Input::new(&self.args).small().into_any_element()))
            .child(
                Checkbox::new("javadoc-tests")
                    .label(text("Include test sources"))
                    .checked(self.options.tests)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.options.tests = *on;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("javadoc-open")
                    .label(text("Open generated documentation in browser"))
                    .checked(self.options.open)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.options.open = *on;
                        cx.notify();
                    })),
            );
        let ready = !self.output.read(cx).value().trim().is_empty();
        let buttons = vec![
            Button::new("javadoc-cancel")
                .small()
                .label(text("Cancel"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(JavadocEvent::Close)))
                .into_any_element(),
            div()
                .debug_selector(|| "javadoc-ok".into())
                .child(
                    Button::new("javadoc-ok")
                        .small()
                        .primary()
                        .label(text("Generate Javadoc"))
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .into_any_element(),
        ];
        let weak = cx.weak_entity();
        dialog::modal(
            "javadoc-dialog",
            "Generate Javadoc",
            px(520.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(JavadocEvent::Close)).ok();
            },
            cx,
        )
    }
}

fn failed(ws: &mut Workspace, why: &str, cx: &mut Context<Workspace>) {
    ws.notify(Level::Error, message("Couldn't generate the Javadoc: {error}", "error", why), cx);
}

pub fn open(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let file = ws.active_editor(cx).map(|v| v.read(cx).path.clone());
    let found = jvmmodules::load(ws.backend(), &root, file.as_deref(), cx);
    cx.spawn_in(window, async move |this, cx| {
        let found = found.await;
        this.update_in(cx, |ws, window, cx| {
            let (modules, module) = match found {
                Ok(found) => found,
                Err(e) => return failed(ws, &e.message, cx),
            };
            let options = load_options(&ws.backend().dirs.data, &root);
            let dialog = cx.new(|cx| JavadocDialog::new(modules, module, options, window, cx));
            cx.subscribe_in(&dialog, window, move |ws, _, event: &JavadocEvent, window, cx| {
                ws.close_dialog(window, cx);
                if let JavadocEvent::Generate(module, options) = event {
                    store_options(&ws.backend().dirs.data, &root, options);
                    save_and_generate(ws, module.clone(), options.clone(), cx);
                }
            })
            .detach();
            let focus = dialog.read(cx).output.focus_handle(cx);
            ws.show_dialog(dialog.into(), Some(focus), window, cx);
        })
        .ok();
    })
    .detach();
}

/// The module is built and documented from what is on disk.
fn save_and_generate(ws: &mut Workspace, module: JvmModule, options: Options, cx: &mut Context<Workspace>) {
    let editors = ws.editors().clone();
    if editors.read(cx).to_save(cx).is_empty() {
        return generate(ws, module, options, cx);
    }
    let weak = cx.weak_entity();
    editors.update(cx, |e, cx| {
        e.save_all_then(
            move |_, cx| {
                weak.update(cx, |ws, cx| generate(ws, module, options, cx)).ok();
            },
            cx,
        )
    });
}

/// `javadoc` in the Run window, never saved.
pub fn run_config(root: &Path, module: &JvmModule, launch: &JavadocLaunch) -> RunConfig {
    let mut config = RunConfig {
        id: format!("javadoc:{}", module.dir),
        name: format!("Javadoc ({})", module.name),
        kind: "shell".into(),
        command: launch.program.clone(),
        args: launch.args.clone(),
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    // Local, whatever the default run target is: the paths are this machine's.
    config.extras.target = Some(String::new());
    config
}

fn generate(ws: &mut Workspace, module: JvmModule, options: Options, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let (of, with) = (module.clone(), options.clone());
    let prepared = ws.backend().call_trusted(cx, move |host, w| async move { prepare(&host, &w, &of, with).await });
    cx.spawn(async move |this, cx| {
        let prepared = prepared.await;
        this.update(cx, |ws, cx| {
            if ws.project().is_none_or(|p| p.root != root) {
                return;
            }
            let launch = match prepared {
                Ok(Ok(launch)) => launch,
                Ok(Err(java)) => return failed(ws, &no_tool(&module, &java, "javadoc"), cx),
                Err(e) => return failed(ws, &e.message, cx),
            };
            if launch.sources == 0 {
                let why = message("Module '{module}' has no Java files in its source folders.", "module", &module.name);
                return ws.notify(Level::Warning, why, cx);
            }
            let config = run_config(&root, &module, &launch);
            let page = options.open.then(|| ide_lsp::path_to_uri_string(&launch.index));
            let run = ws.run_bar().read(cx).run().clone();
            ws.show_tool(ToolId::Run, cx);
            // Starting reads the workspace, which is being updated here.
            cx.defer(move |cx| {
                run.update(cx, |r, cx| {
                    let then = move |_: &mut crate::run::Run, exit: Option<crate::run::Exit>, cx: &mut Context<_>| {
                        if exit.is_some_and(|e| e.code == Some(0))
                            && let Some(page) = page
                        {
                            cx.open_url(&page);
                        }
                    };
                    r.start_then(config, then, cx)
                })
            });
        })
        .ok();
    })
    .detach();
}

/// Builds the module like a launch of it: the sources need what it generates and the modules they use. One with
/// compile errors is documented as far as `javadoc` can read it. The error is the Java that has no `javadoc`.
async fn prepare(
    host: &ide_host::Host,
    window: &str,
    module: &JvmModule,
    options: Options,
) -> IdeResult<Result<JavadocLaunch, String>> {
    let info = ops::java::java_resolve_launch(
        host,
        window,
        PathBuf::from(&module.dir),
        options.tests,
        BuildPolicy::MakeAndContinueOnErrors,
        RequestId::next(),
        true,
        ops::Channel::new(|_: ide_build::compile::BuildEvent| {}),
    )
    .await?;
    if let Some(hint) = jdk_hint(&info.hints) {
        return Err(IdeError::unavailable(hint.clone()));
    }
    let java = info.java_exec.unwrap_or_else(|| "java".to_owned());
    let mut args = vec![format!("-{}", options.visibility)];
    args.extend(ide_run::import::split_args(&options.args));
    let request = JavadocRequest {
        module: PathBuf::from(&module.dir),
        test: options.tests,
        java: PathBuf::from(&java),
        class_paths: info.class_paths,
        module_paths: info.module_paths,
        output: PathBuf::from(&options.output),
        args,
    };
    Ok(ops::java::java_javadoc(host, window, request, RequestId::next()).await?.ok_or(java))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_options_are_kept_per_project_and_an_unknown_visibility_is_protected() {
        let data = tempfile::tempdir().unwrap();
        let (shop, other) = (Path::new("/shop"), Path::new("/other"));
        assert_eq!(load_options(data.path(), shop), Options::default());
        let chosen = Options { output: "docs/api".into(), visibility: "private".into(), ..Default::default() };
        store_options(data.path(), shop, &chosen);
        store_options(data.path(), other, &Options { visibility: "odd".into(), ..Default::default() });
        assert_eq!(load_options(data.path(), shop), chosen);
        assert_eq!(load_options(data.path(), other).visibility, "protected");
    }
}
