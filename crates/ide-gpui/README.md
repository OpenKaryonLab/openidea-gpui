# The native app

Reference for `openidea-gpui`: a few less obvious commands, where the app keeps its data, and its known limits.

## Editor and project shortcuts

- With Vim off, choose **Edit → Macros → Start Recording Macro**. Type text in the editor and
  use navigation or deletion keys. Choose **Stop Recording Macro** and **Play Last Macro**.
  Use **Name Last Macro** to keep it across restarts. Search for the name in **Find Action**
  to play or delete it, or in **Settings → Keymap** to assign a shortcut.
- **Code → Reformat Changed Text** compares the live document with the tracked version at HEAD.
  The formatter must support range formatting. One Undo restores all the original changes.
- Enable **File Nesting** in the Project tree options. **File Nesting Rules** accepts comma-separated
  parent and child suffixes such as `.js=.js.map, .css=.css.map`. The chevron folds generated files.
  Selecting, moving or deleting a parent still acts only on the selected file.
- Open **Background Tasks** in the status bar to pause or resume an active indexing pass.
  Already indexed files stay searchable.

## Comparing files

Run `openidea-gpui diff LEFT RIGHT` for a read-only two-file comparison. Use
`openidea-gpui diff LEFT ORIGINAL RIGHT` to see both versions against the original in the middle.
`--diff` also works. Choose **File → Compare Files** or select two or three files in the
Project tree and choose **Compare Files**. The tree uses the displayed row order. Use the up and down arrows on the comparison toolbar
to visit differences on either side.

Right-click in an editor and choose **Compare with Clipboard** to compare copied text with the
selection or, when nothing is selected, the complete in-memory document.

## Data locations

The experimental KaryoForge GPUI client uses the profile name `org.openkaryon.karyoforge-gpui`.
It keeps configuration and data under the platform's configuration and data directories.
The client leaves existing OpenIDEA profiles in place. Override either location with an absolute path:

- KARYOFORGE_GPUI_CONFIG_DIR for configuration
- KARYOFORGE_GPUI_DATA_DIR for UI state, recovery files and caches

On Unix desktops, a second launch forwards its arguments to the running instance.
Set KARYOFORGE_GPUI_NEW_INSTANCE=1 to start a separate process.

Things that live outside these folders are shared with any other tool, as usual: your projects, the per-project `.openidea/` folder, and toolchain folders such as `~/.cargo` and `~/go` that language support reads.

## Known limits

- Releases target macOS on Apple Silicon and Linux x86_64. The experimental Windows workflow still needs validation on a Windows desktop.
- Releases so far are ad-hoc signed and not notarized; `packaging/macos/bundle.sh` can sign with a Developer ID and notarize (see [packaging](../../packaging/README.md)).
- On Linux and Windows, use Ctrl+S to save, Ctrl+F to find, Ctrl+Shift+F to search the project, and Ctrl+Alt+Shift+O to open a folder. Some shortcuts still use Super or the Windows key and some menus show macOS symbols.
- Some mouse, trackpad and input-source gestures are checked by hand only ([#99](https://github.com/Pecnikas/openidea-gpui/issues/99) to [#106](https://github.com/Pecnikas/openidea-gpui/issues/106)).
- Without CodeLLDB, Rust is debugged with lldb-dap, which evaluates C: Rust conditions and watches are refused with a message, and CodeLLDB is offered for installation.
- Run while the same configuration runs opens a second tab instead of replacing it.
- On Windows a second launch starts a second process. New Window, Open in New Window and several folder arguments share one process.
- A recovered file that no longer exists on disk is not restored into a tab.
- Rebuilding over a debuggee that still runs can hang lldb-dap when the program was started by Run or from a terminal.
- Not in this version: remote development ([#83](https://github.com/Pecnikas/openidea-gpui/issues/83)).
- Refactorings beyond rename, and Local History, are included but are not checked on screen ([#107](https://github.com/Pecnikas/openidea-gpui/issues/107)).
- YAML files of a project inside a folder whose name starts with a dot (`~/.dotfiles/ci`) get no SchemaStore schema by their name: yaml-language-server's patterns skip such folders. Pick the schema in the status bar's schema widget; the choice is kept in the project settings.

