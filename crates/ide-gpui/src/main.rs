// A release build on Windows is a GUI program: no console window opens with it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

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

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod allocator;
#[cfg(target_os = "linux")]
mod raster;

fn main() {
    // Started by the app itself to send Ctrl+C to the console of a run it stops.
    #[cfg(windows)]
    if let Some(code) = ide_run::run_interrupt_helper() {
        std::process::exit(code);
    }
    #[cfg(windows)]
    let attached = console::attach();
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
    if let [_, flag] = raw.as_slice()
        && matches!(flag.as_str(), "--version" | "-V")
    {
        println!("{}", ide_gpui::commands::version());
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
    ide_gpui::startup::begin();
    // A Finder launch has no shell PATH. Both calls change the environment, so they run before any thread starts.
    #[cfg(unix)]
    ide_core::process::restore_interrupts();
    ide_core::process::raise_open_file_limit();
    ide_gpui::daemons::mark_process();
    let dirs = Dirs::from_env();
    let args = ide_gpui::commands::arguments(std::env::args_os().skip(1).map(PathBuf::from));
    if args.first().is_some_and(|p| p == std::path::Path::new("--diff")) {
        if !matches!(args.len(), 3 | 4) {
            eprintln!("Usage: karyoforge diff LEFT [ORIGINAL] RIGHT");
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
    #[cfg(target_os = "linux")]
    let rendering = ide_workspace::settings::SettingsStore::load(&dirs.config, None)
        .read_effective(|settings| settings.appearance.rendering_mode);
    #[cfg(target_os = "linux")]
    let economical = raster::limit_requested(rendering);
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    allocator::configure(economical);
    #[cfg(target_os = "linux")]
    gpui_kit::software_rendering::configure(rendering != ide_core::settings::RenderingMode::Standard);
    ide_tools::drop_moved_venvs(&dirs.data.join("tools"));
    let refresh_shell_path = ide_host::shell_env::inherit_login_shell_path(IDENTITY);
    ide_tools::extend_process_path(&dirs.data);
    #[cfg(target_os = "linux")]
    if economical {
        // SAFETY: like the PATH setup above, this precedes shell refresh and instance workers.
        unsafe { ide_core::process::limit_client_raster_threads() };
        if let Some(driver) = raster::software_driver_requested() {
            // SAFETY: renderer configuration still precedes every worker.
            unsafe { ide_core::process::select_client_vulkan_driver(std::ffi::OsStr::new(&driver)) };
        }
    }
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
    #[cfg(windows)]
    attached.detach();
    gpui_kit::application().with_assets(ide_gpui::icons::Assets).run(move |cx| {
        gpui_kit::init(cx);
        if let Err(e) = Backend::init(cx, dirs) {
            eprintln!("cannot start the backend: {e}");
            cx.quit();
            return;
        }
        ide_gpui::startup::mark("backend");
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
        ide_gpui::wintabs::init(cx);
        ide_gpui::wintabs::update_dock(&Backend::recent_projects(cx), cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                Workspace::shutdown_and_quit(cx);
            }
        })
        .detach();
        ide_gpui::commands::open_arguments(args, cx);
        ide_gpui::startup::mark("window");
        ide_gpui::mcp::startup(&Backend::core(cx).host());
        ide_gpui::filelinks::startup(cx);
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

/// A GUI program started from a console has none: it writes its command-line output (a usage error, a helper's
/// answer) to that console once attached to it, and lets it go before the window opens, so that a Ctrl+C typed there
/// later does not end the IDE. Output redirected to a file or a pipe needs neither.
#[cfg(windows)]
mod console {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_HANDLES: [u32; 3] = [-10i32 as u32, -11i32 as u32, -12i32 as u32];

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
        fn FreeConsole() -> i32;
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetStdHandle(which: u32, handle: *mut c_void) -> i32;
    }

    /// The standard handles that had none before the console came.
    pub struct Attached(Vec<u32>);

    pub fn attach() -> Attached {
        // SAFETY: plain Win32 calls on the process's own standard handles.
        unsafe {
            let unset: Vec<u32> = STD_HANDLES.into_iter().filter(|&h| GetStdHandle(h).is_null()).collect();
            if !unset.contains(&STD_HANDLES[1]) || AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return Attached(Vec::new());
            }
            Attached(unset)
        }
    }

    impl Attached {
        pub fn detach(self) {
            if self.0.is_empty() {
                return;
            }
            // SAFETY: as in `attach`; the handles the console filled in are cleared again.
            unsafe {
                FreeConsole();
                for h in self.0 {
                    SetStdHandle(h, std::ptr::null_mut());
                }
            }
        }
    }
}
