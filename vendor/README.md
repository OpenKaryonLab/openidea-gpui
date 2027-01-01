# Vendored crates

Each folder has an `OPENIDEA.md` with origin, version and what was left out. Patches to vendored sources are
marked with `OpenIDEA:` in the code and listed here, one line per purpose (file, what, why).

## gpui-component 0.12.0

| file | what | why |
|---|---|---|
| `highlighter/registry.rs` | On-demand grammar resources | Prepare unused queries on their first lookup while preserving aliases and overrides. |
| `src/input/popovers/completion_menu.rs` | 16 px kind icon (6 px gap) before each label, matched characters bold in `CompletionMenuOptions::match_color` (web `--fg-completion-match`), keyword rows bold | completion popup parity (B28): kind icons, bold match, keywords bold |

| `src/input/popovers/completion_menu.rs` | row height from `CompletionMenuOptions::row_height`, 11 rows visible; the selected row is reported to the editor and resolved through `CompletionProvider::resolve_item` | completion popup: web row height, 11 rows, resolve of the selected item (B28) |
| `src/native_menu/{mod,macos}.rs` | an item shows the key bound to its action (key equivalent and modifiers of the first binding in the focus path; single character keys) | editor context menu shows shortcuts (B39) |
| `src/highlighter/registry.rs`, `languages/rust/highlights.scm` | highlight names `constant.builtin` (number colour), `function.call`, `function.macro`, `function.method` (default colour); Rust calls are captured as `function.call` | literals and calls coloured as the web (A2, B26) |
| `Cargo.toml`, `src/highlighter/languages.rs`, `languages/kotlin/highlights.scm` | Kotlin uses tree-sitter-kotlin-ng and a query written for it | both Kotlin crates export `tree_sitter_kotlin`; the linker picked ng, so the sg query did not compile and Kotlin had no colours |
| `src/highlighter/highlighter.rs` | `SyntaxHighlighter::try_new` | a test sees a query that does not compile (it fell back to plain text silently) |
| `src/highlighter/highlighter.rs` | `set_injection_finder`, `InjectionFinder`: the application names parts of a text in other languages, also for grammars without an injections query | the string after a `language=` comment is coloured as that language |
| `src/highlighter/highlighter.rs` | an injected language that is not found under its name is looked for in lower case | the text of `<<SQL` in Perl, and a Markdown fence with "SQL" |
| `src/highlighter/languages.rs`, `languages/java/injections.scm` | Java has an injections query | SQL in MyBatis, Spring Data and JPA query annotations is highlighted |
| `src/highlighter/registry.rs` | `ThemeStyle.background` | the markup of documentation comments has a background in Islands Light |
| `src/highlighter/languages.rs` | tsx uses the patched typescript query and the javascript injections; lua and scala have no locals query, scala 0.26.3 like `ide-language` (two versions exported `tree_sitter_scala`), scala method calls are `function.call` | tsx methods and calls had no function colour; a Lua function declaration was coloured as a local definition |
| `src/highlighter/registry.rs`, `src/input/input.rs` | `HighlightThemeStyle::editor_gutter_border` (`editor.gutter.border`) | gutter border (B8) |
| `src/button/button.rs` | the focus ring is drawn only while the last input was the keyboard (`window.last_input_was_keyboard()`) | web `:focus-visible`: no ring after a mouse click (A20) |
| `src/theme/mod.rs`, `src/dialog/dialog.rs` | `Theme::input_background` is `secondary`; a dialog is painted in `muted` | fields, check boxes and dialogs had the grey of the window frame, `background` here |
| `src/diff/mod.rs` | `Diff::code_size(Pixels)`: text size and row height of the code | the unified diff follows the editor zoom |

## gpui-base 0.12.0

| file | what | why |
|---|---|---|
| input/base/element.rs | skip IME coordinate requests while the sole unmarked caret has no laid-out row | restore the anchor when scrolling back without waking the next frame for invisible coordinates |
| input/base/state.rs | notify and track blink state only while a caret can be painted; keep masked layouts conservative | avoid empty redraws during scrolling while preserving visible and masked carets |
| input/base/element.rs | reuse ordered highlight runs and clip a single visible group in place | avoid sorting and copying unchanged syntax layers during scroll |
| input/base/element.rs | use existing byte offsets and unmasked line lengths, skip unneeded wrap lookups | reduce work in highlighting and layout on scroll |
| input/base/row_cache.rs, input state, element, inline line and gpui-pre/src/text_system.rs | cache exact styled rows by text, runs, tab stops, size and font generation | share expanded layouts on vertical code editor scroll |
| `src/input/editor/lsp/completions.rs`, `gpui-component/src/input/popovers/{completion_menu,caret_anchored}.rs` | `CompletionMenuOptions::kind_icon` (the host draws the kind icon, the Lucide ones were not served); no empty documentation panel; the popup is shifted left to fit the window instead of squeezed | completion popup look (B28) |
| `src/link_opener.rs`, `src/text/text_view.rs`, `gpui-component/src/input/popovers/mod.rs` | `LinkOpener`, a global that opens the links clicked in text views and hovers | plugins open links of their hosts in the IDE |
| `src/input/base/state.rs` | `insert_pair`: a pair written at the cursors that the editor treats as closed by itself | `#{}` in Ruby strings (Smart Keys) |
| `src/input/editor/spacers.rs` | `refresh_semantic_tokens` | asked again when the server becomes ready |
| `src/input/base/state.rs`, `base/element.rs`, `base/tab_stops.rs`, `editor/display_map/inline_line.rs` | `InlayHint` (offset + label, and a colour for a swatch) on the state: `set_inlay_hints`, shifted through every edit, drawn as an empty-range inline fragment; tab stops of the piece after a hint start at its x; a click on a hint resolves to its offset | inlay hints (B13) |
| `src/input/editor/lsp/{mod,semantic_tokens}.rs`, `editor/mod.rs`, `base/kind.rs`, `base/state.rs` | the semantic token cache survives an edit and is moved through it (`adjust_annotations` gets the old text); `semantic_tokens_cache()` | colours keep their place until the next answer |
| `src/input/editor/lsp/{completions,overlay}.rs`, `base/{kind,state}.rs`, `editor/mod.rs` | `CompletionMenuOptions::row_height`, `CompletionProvider::resolve_item`, selection and `focused` in `CompletionMenuState`, a typed commit character accepts the selected item when the user navigated (`before_text_typed`) | completion commit characters and resolve (B28) |
| `src/input/editor/lsp/{completions,mod}.rs`, `gpui-component/src/input/popovers/code_action_menu.rs` | `Lsp::code_action_menu` (`CodeActionMenuOptions`: UI font, text size, row height, icon per action); preferred rows bold, a divider between quick fixes and the other actions | quick-fix popup look (B33) |
| `src/input/editor/lsp/{completions,overlay}.rs` | `CompletionMenuState::session` (set by a request, kept by the hide of an edit, cleared by any other hide), `keep_completion_session` in `base/state.rs`; a deletion inside the typed word asks again and keeps the menu open | backspace in the prefix closed the popup |
| `src/input/editor/lsp/{hover,mod}.rs` | `Lsp::hover_delay` instead of the fixed 150 ms | hover delay 500 ms as web (B31) |
| `src/input/editor/lsp/completions.rs` | `refresh_completions`: asks the provider again for the open list's word while its first row is selected | the plugins' items show before a slow server's, which join the same list |
| `src/input/base/state.rs` | `steps_over()`: whether a typed closer only moves the caret over the one there | a Go template's block start is finished by a `}` that is typed or stepped over |
| `src/input/base/state.rs` | `set_keys_only(bool)`: `accepts_text_input` is false while set | an input method wrote text into the editor in Vim's Normal mode |
| `src/input/base/state.rs` | `replace_text_in_range_silent` is public | snippet mirrors are written without opening the completion menu (B30) |
| `src/input/editor/lsp/overlay.rs`, `base/state.rs` | `take_committed_by_char()`, `take_accepted_data()` (the `data` of the accepted item); the character before the caret is read with `chars_at` (a slice end inside a multi-byte character panicked) | no snippet session when a commit character accepted the item |
| `src/input/base/{state,cursor,undo_manager}.rs` | `selections()`, `set_selections()`, `edit_atomic()` (one undo step for several edits, selections kept for redo), `replace_text_in_ranges` public; alt+shift click adds or removes a caret, alt click, middle button and column mode (`set_column_mode`) start a block | several carets (B19); the in-kit tests that click with alt only were not adapted (not run by `-p ide-gpui`) |
| `src/input/base/state.rs` | `set_history_paused(bool)` (edits are not recorded while paused) | rename in place keeps its live edits out of the undo history (B34); `clear_history()` drops the steps when an edit was made while paused |
| `src/input/base/{state,element}.rs` | `set_corner_inset`: the wrap width of every line shrinks by it (at most half the text width) | the inspection widget covered the end of long lines (screen-5 #34) |
| `gpui-component/src/input/popovers/{completion,code_action}_menu.rs` | `handle_action` no longer calls `cx.propagate()` for a handled Enter | accepting an item with Enter also typed a newline (the key event kept propagating to the input handler) |
| `src/input/editor/line_decorations.rs`, `base/{kind,element,state}.rs`, `editor/mod.rs` | `LineDecoration::with_slot`, `LineDecorationProvider::gutter_icon_slots` (the icon column is as many icons wide), `EditorState::gutter_icon_slot_at` | run and inheritance icons and the breakpoint on one row, each clickable (B6, B7) |
| `src/input/base/state.rs` | `skip_history_step(redo)` moves the top undo (redo) step to the other stack without replaying it | a refactoring undone or redone by the host is one step in every open file (B45) |
| `src/input/base/{state,undo_manager}.rs` | `join_history_steps()` makes the last two undo steps one | a completion and the edit it brings along (an import, the `f` of an f-string) are undone together |
| `src/input/base/state.rs` | `replay_history_step(undo)` is undo / redo without the field focused | the CSV Data view takes undo and redo while the text field is not drawn |
| `src/input/editor/lsp/completions.rs`, `src/input/base/state.rs` | `is_context_menu_open` and `indent_of_next_line_at` are public | shift+Enter (Start New Line) hands the key back to the completion list when it is open and indents like Enter (B23) |
| `src/input/base/element.rs` | fold column 16 px (was 18), chevrons only on gutter hover or when folded, not on the current line | web fold gutter (B4) |
| `src/input/base/state.rs`, `src/input/editor/lsp/overlay.rs` | `InputEvent::CompletionAccepted(data)` after an item is inserted | kotlin-lsp items carry no text: the host runs their command (B30) |
| `src/input/base/state.rs` | `InputEvent::Typed(text)` after typed (not replayed) text, also when a typed closer only moves the caret | the host formats a statement as it is typed (#476) |
| `src/input/editor/language_config.rs`, `src/input/base/state.rs` | `LanguageConfig::{dedent_after, quote_prefixes}`: a line that ends a block, words that may stand before an automatically closed quote | the `[editing]` rules of language definitions |
| `src/input/mod.rs` | `LanguageConfig` is `pub` | `set_language_config` could not be called from outside the kit: YAML indent rule (B24) |
| `src/input/base/{state,element}.rs` | `set_overview_lane_width` / `overview_lane_width`; overview mark minimum height 3 px (was 6) | 12 px lane with the web's own 6 px thumb and 3 px marks (B9) |
| `gpui-base/src/input/editor/highlighting.rs`, `gpui-component/src/highlighter/input_adapter.rs`, `src/input/base/state.rs` | `InputHighlighter::{is_string_or_comment, tag_names_at}` (default no), `EditorState::{in_string_or_comment, tag_names_at}` read from the syntax tree | brackets in strings and comments do not pair, HTML / JSX tag names pair (B16) |
| `src/input/base/state.rs` | `gutter_column_span(column)`: x and width of a gutter column as last painted | the 6 px triangle of deleted lines is painted at the change lane (B2) |
| `src/input/base/{element,state}.rs` | a row with a decoration background gets no active-line fill (text and gutter); `active_fill_row()` | the line a debugger stands at keeps its band under the caret |
| `src/input/editor/highlighting.rs`, `base/element.rs` | `InputEditorStyle::editor_gutter_border`: 1 px line at the gutter's right edge | gutter border (B8) |
| `src/input/base/state.rs`, `element.rs` | `painted_styles(range)`: the syntax and semantic styles of a byte range as painted | Export to HTML writes the text in the editor's colours |
| `src/input/base/state.rs` | `syntax_styles(range)`: the highlighter's styles of a byte range | sticky lines are drawn with the syntax colours (B12) |
| `src/highlighter/input_adapter.rs`, `src/input/base/element.rs` | the closer row of a brace fold goes with the fold, the placeholder repeats it after the chip | fold keeps `}` on the folded line as the web (screen-4 #3) |
| `gpui-component/src/input/popovers/completion_menu.rs`, `src/list/list.rs` | the docs panel goes beside the list or below it by the list's painted width (`List::painted_width`), at 480 px, with the whole markdown in a scrolling box capped at the list's height and reset to the top per item; the popup flips above the caret by the list's height alone (`CaretAnchoredPopup::fit_height`) | docs panel empty or cut off in a normal window (N18) |
| `src/input/base/state.rs`, `src/input/editor/indent.rs`, `src/input/base/element.rs` | `set_indent_guide_colors` / `indent_guide_colors`: level k of the indent guides is painted in colour k mod n (none: the border colour as before) | rainbow indent guides (#120) |
| `src/input/base/state.rs`, `src/input/editor/indent.rs`, `src/input/base/element.rs` | `set_indent_level_fills` / `indent_level_fills`: the whitespace of indent level k is filled with colour k mod n | rainbow indent guides, Fill indent levels |
| `src/input/base/{state,element}.rs`, `src/input/editor/highlighting.rs`, `gpui-component/src/input/input.rs` | `set_fold_end_arrows`, `fold_ending_at`, `fold_end_icon_renderer`: a chevron at the last line of an open block collapses it | bottom folding arrows |
| `src/input/editor/decorations.rs`, `src/input/base/element.rs` | `RangeDecorationStyle::Rule`: a 1 px line across the text area at the top of the decoration's first row; `TextDecorationCollection::get` | method separators (#120); tests read the rainbow bracket colours |
| `gpui-component/src/highlighter/{registry,highlighter}.rs`, `gpui-base/src/input/editor/{highlighting,mod}.rs`, `lsp/semantic_tokens.rs` | `HighlightStyleResolver::style_in(language, name)`, `SyntaxColors::{languages, others}`, `ThemeStyle::underline`: styles for one language, names beyond the fixed list, underlined names; unset parts come from the parent name | C#, Rust, Java, Kotlin and JSON attributes of the Color Scheme |
| `src/input/editor/highlighting.rs`, `src/input/base/state.rs`, `gpui-component/src/highlighter/input_adapter.rs` | `InputHighlighter::syntax_nodes`, `EditorState::syntax_nodes`: the tree's nodes over byte ranges, none while a background parse runs | plugins that colour text from the syntax tree |
| `src/input/base/{state,element}.rs` | `InlayHint::color`: the text colour, without the chip | messages plugins write after line ends |
| `src/input/editor/lsp/{mod,hover,overlay}.rs`, `gpui-component/src/input/{overlay,popovers/hover_popover}.rs` | `Lsp::hover_card` draws the host's buttons over its own hover, which loads no images; `replace_hover`; a hover with a new text at the same range is built again | hover cards of plugins |

## gpui-pre 0.3.15 (the `gpui` of gpui-kit's default feature)

| file | what | why |
|---|---|---|
| `src/app/test_context.rs` | `VisualTestContext::frame_wake_count` exposes the test window's existing counter | regression checks cover window invalidation as well as widget notifications |
| src/frame_trace.rs, window.rs and gpui-base input/base/element.rs | opt-in frame boundary events and inclusive editor timings | count draw attempts without stage clocks, or separate main-thread work from driver waits in the Linux pilot |
| src/window/editor_row.rs, window.rs, platform.rs, scene.rs | replay immutable row glyphs with the current draw order | avoid repeated atlas lookups when shifting visible text |
| `src/scene.rs`, `src/path_winding.rs` | compare ordered primitives and expose painted bounds | invalidate both old and new pixels during software rendering |
| `src/window.rs` | `Window::set_ui_zoom` / `ui_zoom`: `scale_factor` = platform scale x zoom, `viewport_size`, `bounds().size`, `visual_viewport_bounds` and the tracked mouse position are divided by the zoom; `resize`, `show_window_menu`, `set_traffic_light_position` and the IME rectangle are multiplied by it; `window_bounds` (saved frame) stays in OS points | whole-window IDE zoom (View > Zoom IDE), every px size scales |
| `src/interactive.rs` | `PlatformInput::unzoom`, called in the platform `on_input` callback (OS events only; events GPUI synthesizes are not divided): mouse, scroll (pixel deltas), pinch, touch, long press, drag and file drop positions are divided by the zoom | pointer input in the zoomed space |
| `src/platform.rs` | `PlatformInputHandler`: `bounds_for_range` / `selection_bounds_for_range` are multiplied, `character_index_for_point` divided by the zoom | IME candidate window and text services use OS points |
| `src/platform/test/platform.rs`, `src/app/test_context.rs` | `TestAppContext::set_can_select_mixed_files_and_dirs`: the test platform can answer `can_select_mixed_files_and_dirs` with false | tests cover the separate Folder… chooser of Linux and Windows |
| `src/platform/test/platform.rs`, `src/app/test_context.rs` | `open_with_system` keeps the path, `TestAppContext::opened_path` returns it | tests of Open in Associated Application on Windows |

## gpui-component 0.12.0 (zoom)

| file | what | why |
|---|---|---|
| `src/native_menu/macos.rs` | the popup position is multiplied by `Window::ui_zoom()` | AppKit places the menu in unzoomed view points |
| `src/highlighter/input_adapter.rs` | `next_branch_row`: a Svelte block folds up to its next `{:else}`, `{:then}` or `{:catch}` | each branch folds on its own |
| `src/menu/popup_menu.rs` | the menu height limit reads `viewport_size` (zoomed) instead of `window_bounds` (OS points) | menu height under IDE zoom |
