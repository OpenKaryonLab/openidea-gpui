#[cfg(unix)]
use futures::StreamExt as _;
#[cfg(unix)]
use ide_gpui::backend::Core;
use ide_gpui::backend::{Backend, Dirs, IDENTITY};
#[cfg(unix)]
use ide_gpui::instance::{self, Claim};
use ide_gpui::workspace::Workspace;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::{Arc, OnceLock};

fn main() {
    // Started by `ssh` or `git` as their askpass program: hand the prompt to the running app and print its answer.
    if let Some(code) = ide_ssh::askpass::run_helper() {
        std::process::exit(code);
    }
    let raw: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    if let [_, flag, dir, abis, density, locale] = raw.as_slice()
        && flag == "--openidea-android-apks"
    {
        match ide_gpui::android::apk::select(std::path::Path::new(dir), abis, density, locale) {
            Ok(names) => println!("{}", names.join("\n")),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        ide_gpui::android::apk::register(exe);
    }
    if let Some(project) = ide_mcp::stdio_request(&raw) {
        let data = Dirs::from_env().data;
        std::process::exit(ide_mcp::stdio::run(&ide_mcp::discovery_path(&data), project));
    }
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).init();
    // A Finder launch has no shell PATH. Both calls change the environment, so they run before any thread starts.
    #[cfg(unix)]
    ide_gpui::signals::restore_defaults();
    #[cfg(unix)]
    ide_gpui::daemons::mark_process();
    let dirs = Dirs::from_env();
    let args = ide_gpui::commands::arguments(std::env::args_os().skip(1).map(PathBuf::from));
    if args.first().is_some_and(|p| p == std::path::Path::new("--diff")) {
        if !matches!(args.len(), 3 | 4) {
            eprintln!("Usage: openidea-gpui diff LEFT [ORIGINAL] RIGHT");
            std::process::exit(2);
        }
        if let Some(path) = args[1..].iter().find(|p| !p.is_file()) {
            eprintln!("Cannot compare {}: not a regular file", path.display());
            std::process::exit(2);
        }
    }
    #[cfg(unix)]
    let primary = match instance::claim(&dirs.data, &args) {
        Claim::Forwarded => return,
        Claim::Primary(primary) => Some(primary),
        Claim::Alone => None,
    };
    ide_tools::drop_moved_venvs(&dirs.data.join("tools"));
    let refresh_shell_path = ide_host::shell_env::inherit_login_shell_path(IDENTITY);
    ide_tools::extend_process_path(&dirs.data);
    if let Some(refresh) = refresh_shell_path {
        refresh();
    }
    // Only now may another thread start: the PATH changes above assume there is none.
    #[cfg(unix)]
    let core = Arc::new(OnceLock::<Arc<Core>>::new());
    #[cfg(unix)]
    let instance = primary.map(|primary| {
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let core = core.clone();
        // While the app quits, a launch opens its own window: the folders it hands over would have none.
        primary.serve(move |args| core.get().is_none_or(|c| !c.quitting()) && tx.unbounded_send(args).is_ok());
        rx
    });
    gpui_kit::application().with_assets(ide_gpui::icons::Assets).run(move |cx| {
        gpui_kit::init(cx);
        if let Err(e) = Backend::init(cx, dirs) {
            eprintln!("cannot start the backend: {e}");
            cx.quit();
            return;
        }
        #[cfg(unix)]
        core.set(Backend::core(cx)).ok();
        ide_gpui::theme::init(cx);
        ide_gpui::look::show_splash(cx);
        ide_gpui::keymap::bind(cx);
        #[cfg(unix)]
        let ended = {
            let core = Backend::core(cx);
            ide_gpui::signals::on_terminate(move || {
                ide_gpui::logcat::stop_streams(std::time::Duration::from_secs(1));
                futures::executor::block_on(core.shutdown(ide_gpui::backend::SHUTDOWN_LIMIT));
                std::process::exit(143);
            })
        };
        #[cfg(unix)]
        if let Err(e) = ended {
            tracing::warn!("cannot handle SIGTERM: {e}");
        }
        cx.set_menus(ide_gpui::menus::menus());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                Workspace::shutdown_and_quit(cx);
            }
        })
        .detach();
        ide_gpui::commands::open_arguments(args, cx);
        ide_gpui::mcp::startup(&Backend::core(cx).host());
        if ide_gpui::whatsnew::check_after_update(&Backend::core(cx).host()) {
            Workspace::show_whats_new_in_first(cx);
        }
        #[cfg(unix)]
        if let Some(mut rx) = instance {
            cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
                while let Some(args) = rx.next().await {
                    cx.update(|cx| ide_gpui::commands::open_forwarded(args, cx));
                }
            })
            .detach();
        }
        if let Some(file) = std::env::var_os(ide_gpui::commands::ENV_COMMANDS).map(PathBuf::from) {
            ide_gpui::commands::watch(file, cx);
        }
        cx.activate(true);
    });
}
