//! PyCharm's "Install package <name>" quick fix on an import a Python type checker cannot resolve: installs the
//! package for the file's interpreter (`uv add` in a uv project, else as the Python Packages tool window does) as a
//! background task; the type checkers then restart and the error goes away.

use crate::backend::Backend;
use crate::editor::DocView;
use crate::lsp::Intel;
use crate::prompt::Level;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{IdeEvent, RequestId, TaskId};
use ide_host::ops::Channel;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// basedpyright / Pyright, ty, Pyrefly (and its former name for it).
const MISSING_IMPORT_CODES: [&str; 5] =
    ["reportMissingImports", "reportMissingModuleSource", "unresolved-import", "missing-import", "import-error"];

/// Import names whose distribution is called something else.
const DISTRIBUTIONS: [(&str, &str); 21] = [
    ("attr", "attrs"),
    ("bs4", "beautifulsoup4"),
    ("Crypto", "pycryptodome"),
    ("cv2", "opencv-python"),
    ("dateutil", "python-dateutil"),
    ("docx", "python-docx"),
    ("dotenv", "python-dotenv"),
    ("fitz", "PyMuPDF"),
    ("gi", "PyGObject"),
    ("jwt", "PyJWT"),
    ("magic", "python-magic"),
    ("MySQLdb", "mysqlclient"),
    ("OpenSSL", "pyOpenSSL"),
    ("PIL", "Pillow"),
    ("pptx", "python-pptx"),
    ("serial", "pyserial"),
    ("skimage", "scikit-image"),
    ("sklearn", "scikit-learn"),
    ("usb", "pyusb"),
    ("win32api", "pywin32"),
    ("yaml", "PyYAML"),
];

/// `sys.stdlib_module_names` of Python 3.14, and modules removed since 3.11.
const STDLIB: &str = "abc aifc annotationlib antigravity argparse array ast asynchat asyncio asyncore atexit audioop \
    base64 bdb binascii bisect builtins bz2 cProfile calendar cgi cgitb chunk cmath cmd code codecs codeop collections \
    colorsys compileall compression concurrent configparser contextlib contextvars copy copyreg crypt csv ctypes \
    curses dataclasses datetime dbm decimal difflib dis distutils doctest email encodings ensurepip enum errno \
    faulthandler fcntl filecmp fileinput fnmatch fractions ftplib functools gc genericpath getopt getpass gettext \
    glob graphlib grp gzip hashlib heapq hmac html http idlelib imaplib imghdr imp importlib inspect io ipaddress \
    itertools json keyword lib2to3 linecache locale logging lzma mailbox mailcap marshal math mimetypes mmap \
    modulefinder msilib msvcrt multiprocessing netrc nis nntplib nt ntpath nturl2path numbers opcode operator \
    optparse os ossaudiodev pathlib pdb pickle pickletools pipes pkgutil platform plistlib poplib posix posixpath \
    pprint profile pstats pty pwd py_compile pyclbr pydoc pydoc_data pyexpat queue quopri random re readline \
    reprlib resource rlcompleter runpy sched secrets select selectors shelve shlex shutil signal site smtpd smtplib \
    sndhdr socket socketserver spwd sqlite3 sre_compile sre_constants sre_parse ssl stat statistics string \
    stringprep struct subprocess sunau symtable sys sysconfig syslog tabnanny tarfile telnetlib tempfile termios \
    textwrap this threading time timeit tkinter token tokenize tomllib trace traceback tracemalloc tty turtle \
    turtledemo types typing unicodedata unittest urllib uu uuid venv warnings wave weakref webbrowser winreg \
    winsound wsgiref xdrlib xml xmlrpc zipapp zipfile zipimport zlib zoneinfo";

/// Whether `name` is an absolute dotted module name.
fn is_module(name: &str) -> bool {
    name.split('.').all(|part| {
        part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The top-level module an unresolved-import diagnostic names: the text it covers (`yaml.parser` in
/// `from yaml.parser import …`), else the first quoted name of its message. `None` for other diagnostics and for
/// relative imports.
pub fn missing_module(code: Option<&str>, covered: &str, message: &str) -> Option<String> {
    if !MISSING_IMPORT_CODES.contains(&code?) {
        return None;
    }
    let covered = covered.trim();
    let name = if is_module(covered.trim_start_matches('.')) {
        covered
    } else {
        let quote = |c: char| matches!(c, '"' | '\'' | '`');
        message.split(quote).nth(1)?
    };
    is_module(name).then(|| name.split('.').next().unwrap_or(name).to_owned())
}

/// The PyPI project to install for the top-level module `module`; `None` for the standard library.
pub fn package_for(module: &str) -> Option<&str> {
    if module.starts_with('_') || STDLIB.split_whitespace().any(|m| m == module) {
        return None;
    }
    Some(DISTRIBUTIONS.iter().find(|(import, _)| *import == module).map_or(module, |(_, package)| package))
}

/// Whether `module` is the project's own: next to the file, at the project root or in its `src/`.
fn is_project_module(module: &str, file: &Path, root: &Path) -> bool {
    let folders = [file.parent().unwrap_or(root).to_path_buf(), root.to_path_buf(), root.join("src")];
    folders.iter().any(|dir| {
        dir.join(module).exists()
            || dir.join(format!("{module}.py")).exists()
            || dir.join(format!("{module}.pyi")).exists()
    })
}

fn title(package: &str) -> String {
    crate::locale::message("Install package {name}", "name", package)
}

pub struct Fixes {
    pub backend: Backend,
    pub intel: Entity<Intel>,
    pub path: PathBuf,
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "python-install-package".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().clone();
        let mut packages: Vec<(String, String)> = Vec::new();
        for d in self.intel.read(cx).diagnostics_for(&self.path) {
            let (from, to) = (crate::lsp::offset_of(&text, d.range.start), crate::lsp::offset_of(&text, d.range.end));
            if to < range.start || from > range.end {
                continue;
            }
            let covered = text.slice(from..to.max(from)).to_string();
            let Some(module) = missing_module(d.code.as_deref(), &covered, &d.message) else { continue };
            let Some(package) = package_for(&module).map(str::to_owned) else { continue };
            if !packages.iter().any(|(m, _)| *m == module) {
                packages.push((module, package));
            }
        }
        if packages.is_empty() {
            return Task::ready(Ok(Vec::new()));
        }
        let path = self.path.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let project = host.project(&w)?;
            // A run target's interpreter is the image's: the IDE doesn't install into it.
            let target =
                project.settings.read_effective(|s| s.languages.python.interpreter.trim().starts_with("target:"));
            if target || !project.is_trusted() {
                return Ok(Vec::new());
            }
            let root = project.root.clone();
            Ok(tokio::task::spawn_blocking(move || {
                packages.retain(|(module, _)| !is_project_module(module, &path, &root));
                packages
            })
            .await
            .unwrap_or_default())
        });
        cx.spawn(async move |_| {
            let found = task.await.unwrap_or_default();
            Ok(found
                .into_iter()
                .map(|(_, package)| lsp_types::CodeAction {
                    title: title(&package),
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    data: Some(package.into()),
                    ..Default::default()
                })
                .collect())
        })
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let package = action.data.as_ref().and_then(|d| d.as_str()).map(str::to_owned);
        if let Some(package) = package {
            let view = self.view.clone();
            // The kit calls this inside the editor state's update: the install starts once it returns.
            cx.defer(move |cx| {
                view.update(cx, |v, cx| install(v, package, cx)).ok();
            });
        }
        Task::ready(Ok(()))
    }
}

/// Installs `package` for the interpreter of `view`'s file, as a cancellable background task.
fn install(view: &mut DocView, package: String, cx: &mut Context<DocView>) {
    static INSTALLING: Mutex<Vec<String>> = Mutex::new(Vec::new());
    {
        let mut installing = INSTALLING.lock().unwrap();
        if installing.contains(&package) {
            return;
        }
        installing.push(package.clone());
    }
    let (path, name) = (view.path.clone(), package.clone());
    let heading = crate::locale::message("Installing package {name}", "name", &package);
    let overlay = view.overlay.downgrade();
    let task = view.backend.call_trusted(cx, move |host, w| async move {
        let (sink, id, request) = (host.window_sink(&w), TaskId::next(), RequestId::next());
        let stop = host.clone();
        let _cancel = ide_core::task::on_cancel(id, move || stop.cancel_request(request));
        let progress = Arc::new(move |message: Option<String>, done: bool| {
            sink.emit(IdeEvent::Task {
                id,
                title: heading.clone(),
                message,
                fraction: done.then_some(1.),
                done,
                cancellable: !done,
            });
        });
        progress(None, false);
        let lines = progress.clone();
        let channel = Channel::new(move |line: String| {
            let line = line.trim().to_owned();
            if !line.is_empty() {
                lines(Some(line), false);
            }
        });
        let done = ide_host::ops::sdk::sdk_python_add_package(&host, &w, path, name, request, channel).await;
        progress(None, true);
        done
    });
    cx.spawn(async move |_, cx| {
        let done = task.await;
        INSTALLING.lock().unwrap().retain(|p| *p != package);
        let (level, text) = match done {
            Ok(()) => (Level::Info, crate::locale::message("Package {name} installed", "name", &package)),
            Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => return,
            Err(e) => {
                let head = crate::locale::message("Cannot install package {name}", "name", &package);
                (Level::Error, format!("{head}:\n{}", e.message))
            }
        };
        overlay.update(cx, |o, cx| o.notify(level, text, cx)).ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{is_project_module, missing_module, package_for};

    #[test]
    fn a_diagnostic_names_its_top_level_module() {
        let missing = Some("reportMissingImports");
        let named = |covered: &str, message: &str| missing_module(missing, covered, message);
        assert_eq!(named("yaml.parser", "").as_deref(), Some("yaml"));
        assert_eq!(named("import requests as r", "Cannot resolve `requests.api`").as_deref(), Some("requests"));
        assert_eq!(named(".models", "Import \".models\" could not be resolved"), None);
        assert_eq!(named("", "Import \"..x\" could not be resolved"), None);
        assert_eq!(missing_module(Some("reportUndefinedVariable"), "yaml", ""), None);
        assert_eq!(missing_module(None, "yaml", ""), None);
    }

    #[test]
    fn the_package_is_the_distribution_and_never_the_standard_library() {
        assert_eq!(package_for("yaml"), Some("PyYAML"));
        assert_eq!(package_for("requests"), Some("requests"));
        assert_eq!(package_for("tomllib"), None);
        assert_eq!(package_for("_socket"), None);
    }

    #[test]
    fn the_projects_own_modules_are_not_packages() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("src/shop")).unwrap();
        std::fs::write(tmp.path().join("tools.py"), "").unwrap();
        let file = tmp.path().join("tests/test_a.py");
        assert!(is_project_module("shop", &file, tmp.path()));
        assert!(is_project_module("tools", &file, tmp.path()));
        assert!(!is_project_module("requests", &file, tmp.path()));
    }
}
