# KaryoForge for Linux

Build from the KaryoForge checkout, including `packaging/karyoforge`.
The launcher is `karyoforge`. Keep `openidea-server` beside the executable.
Run `./install.sh` from the extracted directory to add a user menu entry,
a launcher in `~/.local/bin` and the `karyoforge-gpui` compatibility alias.
Set `PREFIX` to an absolute directory for a separate installation.
The archive includes attribution, an optional Jedi profile and `BUILD.txt`
with the application version and source revision.

The packaged desktop needs at least glibc 2.36 (DT_RELR). It is compiled on
Debian 13, whose symbol versions can raise that minimum. The server
keeps ordinary relocations. In the disposable build snapshot only, the
builder verifies crate checksums from Cargo.lock before extracting and
patching Linux dependencies. A plain cargo build from the checkout
therefore uses upstream platform crates. Use the script for profiling.

### Partial redraw on CPU adapters

The packaged WGPU renderer compares ordered paint primitives across frames.
It keeps one colour texture per eligible window and redraws only the damaged
region, optionally separating distant changes on the right edge. The final
copy to the swapchain still covers the whole window. This does not change
scroll event frequency, text layout or language server settings.

The fast path needs a CPU adapter, a surface with COPY_DST support and at
most 8,847,360 pixels. It clears and repaints on first use, size or format
change, destructive atlas changes, a rendering error or insufficient opaque
coverage. Appending a new mask to a fresh monochrome or subpixel page preserves earlier
tiles. A transparent texel between masks isolates linear sampling. Recycled
pages, exact-fit allocations and colour uploads still invalidate history.
The final redraw and the copy share a submission. Earlier regions must be
submitted first because each region rewrites the same instance buffers.
Hardware adapters and ordinary headless captures use the original path.
Quit the process before switching modes. Set `KARYOFORGE_FULL_REDRAW=1`
to bypass retention or `KARYOFORGE_DAMAGE_TRACE=1` to print redraw decisions
and pixel bounds on stderr. Leave tracing unset for timed runs.

### Software rendering modes

Choose **Settings → Appearance → Software rendering** in the global profile,
then restart the IDE. The Linux client reads `appearance.renderingMode` from
the user settings before opening any windows.

| Mode | Scroll copies and direct X11 where supported | Mesa software workers |
| --- | --- | --- |
| Automatic (`auto`, default) | Enabled | One on small VMware guests, otherwise unchanged |
| Standard (`standard`) | Disabled | Unchanged |
| Economy (`economy`) | Enabled | One |

Automatic requires 2–4 available CPUs and at least one DRM render node.
All render nodes must identify as VMware SVGA (15ad:0405). Missing or
ambiguous device information leaves the worker count alone. This is a
startup heuristic. Hardware rendering does not use llvmpipe workers.
An existing `LP_NUM_THREADS` takes precedence. The client sets its own
limit before starting worker threads. The IDE process launcher restores
the shell value for child programs and respects explicit project settings.

For diagnosis, set `KARYOFORGE_SCROLL_COPY` or `KARYOFORGE_X11_DIRTY` to
`0` to disable that optimization or `1` to request it independently of the
mode. Device and surface checks still apply. The presence of
`KARYOFORGE_FULL_REDRAW` disables both, retained drawing and automatic
worker tuning even in Economy mode. Unset it to restore normal operation.

### Text scrolling

The renderer looks for an integer vertical shift. It compares all
intersecting glyphs in paint order, their masks, colours and atlas tiles,
and requires a matching vertically uniform background. A changed atlas
revision, incompatible overlay or failed comparison leaves the affected
area on the ordinary redraw path.

The renderer copies an accepted band through a temporary texture to handle
overlap. The texture is allocated on demand and limited to 2,097,152 pixels
per window. Exposed rows still render normally. The presentation region is
unchanged. Scroll reuse works independently of X11 presentation.
Fractional shifts can cause a normal repaint. Check `shift=Some` in the
damage trace to confirm reuse.

### X11 presentation

Sending only changed rectangles to X11 or Xwayland requires a CPU adapter,
a retained BGRA texture and a compatible little-endian 32-bit X visual.
Native Wayland keeps the ordinary swapchain. Full redraw overrides it.
Exposure resends the full retained image. Unsupported scenes and detected
readback or transport failures switch that window back to the swapchain.
The last region and readback copies share one queue submission. Earlier
regions are submitted before the next writes to the instance buffer.
The readback waits for the device. Padded rows are packed in batches of at
most 512 KiB. For repeated validated scrolls with the same primary clip,
the presenter can shift rows inside the same buffer and read only the
uncovered strips. The buffer may grow to 1 MiB for this path, including
the second region. It retains that capacity for reuse. The presenter sends
the same complete rectangles to X11. It restores the retained texture
before exposure or a change of regions and discards incomplete history
when switching to the swapchain. Other tightly packed rows bypass staging.
Separate rectangles and large transfers
can become visible at different times. Use Standard if you see tearing.

### Checking a rendering change

Compare the same window with and without `KARYOFORGE_FULL_REDRAW=1`.
Restore the same tabs, panel visibility and window bounds between runs.
Wait for the language server to settle and capture the entire client area
after moving the caret, selecting multiple occurrences, showing completion,
opening a notebook, scrolling in both directions and changing the theme.
Include a resize and an unmap/map cycle. Repeat at 100%, 125%, 150%, 175%
and 200% with `GPUI_X11_SCALE_FACTOR` set to 1, 1.25, 1.5, 1.75 and 2.
Compare settled pixels separately from the performance run. A matching
capture does not rule out tearing during presentation.

With `KARYOFORGE_DAMAGE_TRACE=1`, confirm the startup mode, CPU count and
worker decision in `kf-render`. Check for scroll reuse at an integral
scale. With `KARYOFORGE_TRACE_FRAME=summary`, a nonzero `readback` count
indicates direct presentation. Check the terminal and a project launched
from the IDE both with and without an explicit `LP_NUM_THREADS` value.
Remove tracing before collecting timing and memory samples.

### Profiling a scroll

Use `KARYOFORGE_TRACE_FRAME=counts` to check for extra draw attempts without
per-stage clocks. It writes `kf-count draw` and `kf-count present` on entry
to those scopes and skips nested stages and view timings. These are attempts,
not confirmation that a frame reached the screen. Count the two events
separately over the measured interval. Keep this diagnostic run separate
from uninstrumented performance comparisons.

For lower overhead, `KARYOFORGE_TRACE_FRAME=summary` skips per-view timers
and emits one `kf-frame` line when platform drawing returns. Each field is
`NAME=CALLS,WALL_NS,THREAD_CPU_NS`, summed across calls on the current thread
since the last presentation, including any draws without a present.
Input covers the platform callback and includes dispatch. Effects can run
inside an input update, pacing, next-frame callbacks or other app updates.
Do not add these inclusive totals together. Arena cleanup after presentation
appears in the next summary, so use a multi-frame interval for arena_clear.
The workspace, editor area, document and status bar scopes time their render
methods only. The action scope is included in workspace time. For a single
window profile, close other windows in the same process before recording.

Start with `KARYOFORGE_TRACE_FRAME=1` for diagnostic runs only. Stderr records
`kf-stage NAME WALL_NS THREAD_CPU_NS` on scope exit. CPU time is -1 if
unavailable. The scopes are inclusive. In particular, draw contains
request, prepaint (including input_pre, syntax and lines), paint (including
input_paint) and finish. Platform includes acquire, damage, filter, upload,
encode, submit, copy_submit and present. A frame can include multiple inputs
and render regions. Stateful layout scopes use Rust type names.
Compare totals per scroll, not just per invocation.
Queue calls measure host work and possible waits, not asynchronous execution.
Use process and per-thread deltas alongside these records to include Mesa
worker threads. Disable tracing before performance comparisons.

### Editor row reuse

The code editor keeps up to 96 unwrapped styled rows per input. The key
includes text, font generation, font size, tab stop and all style runs.
The WGPU build can replay a visible glyph layer at a different baseline
when the atlas, clip and raster settings still match. This reuses rasterized
glyphs and their positions. The renderer still composites the visible area.

For A/B tests restart the client between configurations. Set
KARYOFORGE_NO_ROW_REPLAY=1 to keep just the layout cache, or set both
KARYOFORGE_NO_ROW_CACHE=1 and KARYOFORGE_NO_ROW_REPLAY=1 to bypass both
optimizations. Add KARYOFORGE_FULL_REDRAW=1 for a full-render reference.
KARYOFORGE_TRACE_ROWS=1 emits layout hit/miss and capture/replay events to
stderr without the text itself. Leave this unset for timed runs.

### Software driver discovery in small guests

In automatic economical rendering on a guest with two to four CPUs and only
the known virtual SVGA render device, an installed lavapipe manifest allows the
client to select the matching software Vulkan drivers. This avoids loading
unrelated hardware driver libraries. Other graphics configurations keep their
ordinary driver discovery.

The selection is limited to the client. Terminals, language servers and run
targets receive the original shell setting. Explicit Vulkan driver paths and
loader selection or disable filters take priority. Set
`VK_LOADER_DRIVERS_SELECT=*` before starting the IDE to keep all drivers
available for comparison. Missing or invalid manifests leave discovery unchanged.

### Optional client memory limit for glibc arenas

On Linux with glibc, try `KARYOFORGE_GPUI_LOW_MEMORY=1 ./karyoforge-gpui`
to cap the desktop client's allocator at two arenas. This can reduce
retained heap memory on small systems. It does not cap total memory and
can increase contention during parallel work. Quit the client completely
before switching modes. Omit the variable to restore normal behaviour.

Existing `MALLOC_ARENA_MAX` or `glibc.malloc.arena_max` settings in
`GLIBC_TUNABLES` take priority. The client calls glibc directly, leaving
allocator settings for language servers, terminals and run targets alone.
This option is independent of the compact launcher's page policy.

### Optional compact launcher

On Linux hosts using transparent huge pages in always mode, launch
`karyoforge-compact` beside `karyoforge` to request ordinary pages
before starting the same client. Arguments and working directory pass
through. The launcher replaces itself and needs no administrator privileges.
This policy also affects child processes such as language servers, terminals
and programs run from the IDE. If those benefit from huge pages, use the
regular executable. Completely quit the previous instance before switching.
System settings are never changed. A denied request prints a warning and
starts the client with the original policy.

### Function layout for the Linux client

The x86-64 Docker build below uses LLD to group functions reached during
startup and editing. Rust libraries are compiled once. After a normal client
link, `layout/layout.py` translates the checked-in function IDs back to
symbols in that exact build. A second client link applies the order and
compares the same functions against the page count saved in the temporary
`client.order.pages` file. Verification fails if the matched names change
or the functions occupy as many or more 4 KiB pages than in the first link.
This checks static placement. Measure runtime PSS separately.
No instrumentation runs in packaged builds.
The remote server uses its normal link. Pass `-e KARYOFORGE_LAYOUT=off`
to the build container for a baseline or a toolchain change. Other
architectures and builds without the LLD flag skip the extra link.

Each ID is the first 16 hex digits of SHA-256 of a mangled Rust v0 name.
The first 42,890 IDs follow the earliest first call across three XWayland
runs that opened a Python workspace and scrolled in the editor. One run
also opened Settings. We then appended the 1,334 remaining matches from
the previous Wayland profile in their original order. This keeps functions
specific to the other display backend in the layout. The linker resolves
each ID against the exact symbol name in the current build.

It contains no source text or paths. The build rejects ambiguous IDs and
a match rate below 90%. Check the reported page counts and compare actual
PSS on a second workspace when updating the compiler or the profile.

To refresh the list, use a fresh, prepared snapshot from a baseline build
in the same builder, with its normal target directory and link flags.
Keep the unstripped baseline, the training executable and its traces together.
The temporary target below must be separate from the release target.

```bash
set -euo pipefail
layout=packaging/karyoforge/layout
python3 -B "$layout/test_layout.py"
training="$(mktemp -d /work/training.XXXXXX)"
cp "$CARGO_TARGET_DIR/release/openidea-gpui" "$training/baseline"
cc -std=c17 -D_GNU_SOURCE -fPIC -O3 -Wall -Wextra -Werror \
  -c "$layout/trace.c" -o "$training/trace.o"
(
  export CARGO_TARGET_DIR="$training/target" OPENIDEA_BUILD=dev
  export RUSTFLAGS="$RUSTFLAGS -C passes=sancov-module -C llvm-args=-sanitizer-coverage-level=1 -C llvm-args=-sanitizer-coverage-trace-pc-guard -C link-arg=$training/trace.o"
  cargo rustc --frozen --release -p ide-gpui --bin openidea-gpui -- \
    -C link-arg=-Wl,-z,pack-relative-relocs
)
strip -o "$training/karyoforge-gpui" "$training/target/release/openidea-gpui"
echo "$training"
```

Run the stripped training client on a Linux desktop with a disposable
profile and `KF_TRAIN_ORDER` set to a new absolute file name per run.
Open a project, use the editor and exit normally. Use the same binary for
every trace. Bring the resulting `*.pcs` files into the training directory.
Generate a new list in the builder and replace the checked-in list only
after comparing the resulting release with the baseline.

```bash
python3 "$layout/layout.py" train "$training/target/release/openidea-gpui" \
  "$training/baseline" "$training/linux-x86_64.ids" "$training"/*.pcs
```

## Build a release with Docker on x86-64 Linux

Commit first. The release is built from an export of that commit, so local
changes, untracked files and `.git` never reach the container. The commit id
goes in separately and is compiled into the client. Run from the root of the
checkout in a separate `bash`, which ends at the first failure. The registry
download needs network access. All compilation and test commands below use the
cached dependencies. Use a fresh dedicated volume for an independent build. The
toolchain image is pinned and Cargo.lock is enforced. Package repository updates
and archive timestamps can change the binary or archive digest between builds.

```bash
set -euo pipefail
[ -z "$(git status --porcelain)" ] || { echo "Commit or remove local changes first" >&2; exit 1; }
revision="$(git rev-parse --verify 'HEAD^{commit}')"
tree="$(mktemp -d)"
git archive "$revision" | tar -xf - -C "$tree"
version="$(awk -F'"' '/^version *=/{print $2; exit}' "$tree/crates/ide-gpui/Cargo.toml")"
context="$tree/packaging/karyoforge"
image=karyoforge-gpui-build:rust100
volume=karyoforge-gpui-work
docker build --target build -t "$image" -f "$context/Dockerfile" "$context"
docker volume create "$volume"
flags=(--mount "type=volume,source=$volume,target=/work"
  --mount "type=bind,source=$tree,target=/input,readonly"
  -e CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang
  -e "RUSTFLAGS=-C link-arg=-fuse-ld=lld")
docker run --rm "${flags[@]}" -w /input "$image" cargo fetch --locked --target x86_64-unknown-linux-gnu
mkdir -p dist
docker run --rm --network none "${flags[@]}" \
  --mount "type=bind,source=$PWD/dist,target=/output" \
  -e KARYOFORGE_OUTPUT=/output -e KARYOFORGE_REVISION="$revision" \
  "$image" bash /input/packaging/karyoforge/build-linux.sh
```

The build used a 25 GiB container limit, ten Cargo jobs and LLVM lld.
For a smaller host lower CARGO_BUILD_JOBS. Keep the Cargo cache outside
the checkout. For a development build mount the checkout itself at `/input`
and leave out KARYOFORGE_REVISION. The archive and `--version` then say `dev`.

Check the archive in the same shell. The client must print the revision. The
two lines after it are the newest glibc each program needs. The search at the
end must find no folder of this host.

```bash
archive="KaryoForge-$version-linux-x86_64.tar.gz"
(cd dist && sha256sum -c "$archive.sha256")
check="$(mktemp -d)"
tar -xzf "dist/$archive" -C "$check"
cat "$check/KaryoForge-$version/BUILD.txt"
docker run --rm --network none --mount "type=bind,source=$check,target=/check,readonly" "$image" bash -ec '
  cd /check/KaryoForge-*
  ./karyoforge --version
  for file in karyoforge openidea-server; do
    echo "$file $(objdump -T "$file" | grep -o "GLIBC_[0-9.]*" | sort -Vu | tail -n 1)"
  done
'
if grep -rlaF -e "$HOME/" -e "$PWD/" -e "$tree/" "$check"; then exit 1; fi
rm -rf "$check"
```

### Focused checks

The release script cleans up its snapshot on exit. Each check below prepares a fresh copy.
Run the interaction tests with the default test profile. The release
profile omits the element bounds that GPUI uses to simulate clicks.

```bash
docker run --rm --network none "${flags[@]}" "$image" bash -ec '
  snapshot=$(mktemp -d /work/snapshot.XXXXXX)
  trap "rm -rf -- $snapshot" EXIT
  cd "$snapshot"
  tar -C /input --exclude=./.git --exclude=./target --exclude=./dist -cf - . | tar -xf -
  python3 packaging/karyoforge/prepare-linux.py
  cargo test --frozen --release -p ide-run --test import_jetbrains
  cargo test --frozen --release -p ide-core --lib -- settings::tests private_temp::tests
  cargo test --frozen --release -p ide-ssh --lib secrets::tests
  cargo test --frozen --release -p ide-plugin --lib
  xvfb-run -a cargo test --frozen --release -p ide-gpui --lib -- session::tests session::pinned_tests memory::tests run::imports::tests daemons::tests instance::tests backend::profile_tests
  xvfb-run -a cargo test --frozen -p ide-gpui --test menus every_area_has_a_menu
  xvfb-run -a cargo test --frozen -p ide-gpui --test statusbar the_memory_indicator
  xvfb-run -a cargo test --frozen -p ide-gpui --test run -- \
    a_configuration_saved_while another_project_never a_failed_detection \
    a_project_trusted_again the_session_follows an_import_is_never
'
```

The SDK and server archive tests need the test image, which also includes curl. In the build image
`a_virtualenv_inherits_the_base_packages_only_when_asked` lacks `python3-venv` and
`project_sdk_then_managed_sdk_with_explicit_settings_winning` lacks `nodejs`.
These tools stay out of the release archive.

```bash
docker build --target test -t karyoforge-gpui-test:rust100 -f "$context/Dockerfile" "$context"
docker run --rm --network none "${flags[@]}" karyoforge-gpui-test:rust100 bash -ec '
  snapshot=$(mktemp -d /work/snapshot.XXXXXX)
  trap "rm -rf -- $snapshot" EXIT
  cd "$snapshot"
  tar -C /input --exclude=./.git --exclude=./target --exclude=./dist -cf - . | tar -xf -
  python3 packaging/karyoforge/prepare-linux.py
  cargo test --frozen -p ide-tools --lib server::tests
  cargo test --frozen --release -p ide-sdk --lib
'
rm -rf "$tree"
```

The ide-gpui tests relink the client in the shared target folder with test
features. Package through `build-linux.sh` only, which builds it again.

The packaged WGPU library tests include pixel comparisons on a fresh
target for each frame. The registry package omits the upstream test fonts.
To run these tests in the same disposable snapshot, supply these unmodified
files under `assets/fonts/` in that snapshot only. Use Zed revision
`a36d4850f3c087bfef8a3552e2e15d72d97efdf4` from the crate metadata.

- `lilex/Lilex-Regular.ttf`
- `lilex/Lilex-Bold.ttf`
- `ibm-plex-sans/IBMPlexSans-Regular.ttf`

Run `cargo test --frozen --release -p gpui-pre-wgpu --lib -- --test-threads=1`
inside that snapshot with a Vulkan adapter (Mesa lavapipe works). The fonts
are test fixtures only and do not belong in the archive.

## Trial on a copy

Extract into an empty directory on Debian 13 or Karyo Linux x86-64 with a
working X11 or Wayland desktop and Mesa or a GPU driver. Use a disposable
project copy without credentials. Trust only reviewed projects. Opening
a trusted build can execute its code. No system installation is needed.

```bash
tar -xzf KaryoForge-*-linux-x86_64.tar.gz
./KaryoForge-*/karyoforge "/absolute/path/to/copy"
```

The profile is `org.openkaryon.karyoforge-gpui` under the XDG config and
data roots. Absolute `KARYOFORGE_GPUI_CONFIG_DIR` and
`KARYOFORGE_GPUI_DATA_DIR` override these roots individually.
Upstream profile migration is off. In a project copy, local configuration
still uses `.openidea/`. Settings → Tools → Updates checks stable KaryoForge releases only on request.
Install updates manually. Remote servers use `~/.karyoforge` by default.
An explicit `OPENIDEA_SERVER_HOME` still takes precedence.

### After an earlier pilot

* Enter saved passwords, passphrases and tokens once more. The pilots kept them
  in the system credential store under the service name of the original
  product. This version has its own name and neither reads nor changes the old
  entries. They stay until you delete them there. Leave those of an installed
  original alone.
* Temporary files go to `karyoforge-<uid>` in the system temporary folder. The
  old `openidea-<uid>` folder is not removed, an installed original uses it too.
* Saved C/C++, Rust and Kotlin single file configurations still compile into the
  old folder. After saving one again in the form, delete its old compile step.

## Python and project migration

* Install the desired servers in your own tools environment. The test used
  ty 1.5.0, BasedPyright 1.40.2 and python-lsp-server 1.15.0. None of these
  interpreters or servers is bundled. Make their commands available in the
  login shell. In a controlled terminal with a prepared PATH, use
  `OPENIDEA_SKIP_SHELL_ENV=1 ./KaryoForge-*/karyoforge /path/to/copy`
  to keep the launcher's environment for this run.
* Choose the Python interpreter explicitly in Settings → Python. The default
  lightweight profile prefers ty and leaves the other type checkers available
  as fallbacks. Explicit server settings take precedence. Disable
  “Prefer ty for lightweight analysis” and reopen for the original selection
  order, including BasedPyright and the optional Rope integration.
  On Linux the lightweight profile asks the built-in ty server to use one
  jemalloc arena and purge unused pages in the background after indexing.
  This applies only to builds using prefixed jemalloc. The IDE leaves an
  inherited or server-specific `_RJEM_MALLOC_CONF` intact. Set it to an
  empty string for ty to use its allocator defaults. Custom server commands
  and other tools do not receive this setting.
* For completion and navigation with Jedi, merge `python-jedi.toml` into
  `.openidea/settings.toml` on a copy and reopen. Preserve existing settings
  and avoid duplicate tables. The command `pylsp` must resolve to a working
  installation with Jedi. This profile disables the built-in type checkers.
  The built-in pylsp entry is scoped to refactorings, so the example defines
  a separate full language server. Undo the added tables to restore defaults.
* From Find Action (Ctrl+Shift+A) use “Import JetBrains Run Configurations”.
  Review ignored options, SDK, working directory, arguments and environment
  before importing. A single chosen configuration becomes selected after a
  successful save. Importing never runs it. Check the selection before Ctrl+R.
  The last selected ID is kept in the local editor session when tabs persist.
  It outlasts a failed detection and restricted mode, not the configuration.
  Ctrl+B in the editor navigates to a definition on Linux.
* Inspect `.openidea/run.toml` before sharing a project. Imported environment
  variables may be sensitive. The importer does not reproduce the whole
  JetBrains module model, interpreter registry, plugin runtime or source roots.
* JVM workflows need an external JDK, Gradle or Maven and any required language
  servers. Kotlin compilation in the pilot used an explicit kotlinc task.
  Notebook execution and Python debugging require ipykernel and debugpy.
  Run the tests on copies before using data from another IDE.

## Bounded local Linux builds

Use a disposable build area for local profiling. Keep release archives and the
source checkout outside it. Run one job at a time. The helpers in this directory
are optional and do not change CI.

### Storage

Provision four independent size-limited filesystems, then mount them in the
builder at the paths below. The limits are on total capacity, including metadata.
Always verify that the underlying host has space for their combined growth.
A Docker named volume by itself does not impose a quota.

| Mount | Maximum GiB | Contents |
| --- | ---: | --- |
| /work | 8 | Source snapshot, Cargo registry and toolchain cache |
| /work/release670 | 22 | Release target |
| /work/check | 15 | Disposable test target |
| /tmp | 5 | Linker scratch and temporary files |

For example, on a Linux host these may be four separate loop-mounted ext4
images or logical volumes. Use fixed sizes and never format existing data.
Keep input snapshots and helper scripts read-only. Seed an empty target with
a copy of a compatible cache only if it fits. Preserve hard links when copying.
When reusing the area, remove obsolete disposable snapshots between jobs.
If a mount is absent, shares a device with another target or exceeds its
limit, the launcher refuses the build. An oversized link can still fail with
ENOSPC inside the target. Leave the limits in place and reduce the job size.

### Execution

Run `watch-disk.py` on the host. Pass the actual Docker virtual disk path
and the arguments to `docker create`. Check the Docker context first. This
example assumes the four capped host mounts are already present and the
prepared source snapshot, toolchains and dependencies are available offline.
The working directory is the packaging directory containing these scripts.

```sh
python3 watch-disk.py "$DOCKER_DATA_DISK" \
  --mount "type=bind,src=$INPUTS,dst=/work" \
  --mount "type=bind,src=$RELEASE,dst=/work/release670" \
  --mount "type=bind,src=$TESTS,dst=/work/check" \
  --mount "type=bind,src=$SCRATCH,dst=/tmp" \
  --mount "type=bind,src=$PWD,dst=/pkg,readonly" \
  -w /work/snapshot.current -e CARGO_TARGET_DIR=/work/check \
  "$TEST_IMAGE" python3 -B /pkg/bounded.py \
  xvfb-run -a python3 -B /pkg/test-batches.py python statusbar
```

The watcher uses Docker's init process so Xvfb can notify its parent that
the display is ready even when the test wrapper is the final command.
The host watcher checks the virtual disk and working directory drives before
starting and approximately every two seconds. If either drops below 40 GiB,
it stops only the container it created. Keep the watcher alive. This is a
secondary safeguard, subject to Docker API availability. The four filesystem
limits remain in force without the watcher. Keep the root filesystem read-only,
avoid other writable mounts, and export only the finished artifact afterwards.
The stopped container retains the exit status and bounded logs for inspection.

Use `cargo fmt -p ide-gpui -- --check` and
`cargo clippy --frozen -p ide-gpui --all-targets -- -D warnings` for preflight
checks. For a profiling client, use the release target and build only the client
with the same layout verification as in `build-linux.sh`. Package the complete
release separately.

### Test selection

Run `test-batches.py` without arguments for library tests, with target names
for a focused run, or with `--full` for library, binary, integration and doc
tests. The default batch size is one. The maximum is three. Each integration
target retains its own process. Cargo supplies the executable paths. Only
selected test executables inside the disposable debug target are unlinked
after success. A failure stops the sequence and leaves that batch available
for inspection. The tool does not retry failures, skip tests or purge existing
caches. Review failures before rerunning. Use `python3 -B /pkg/test_guards.py`
inside the bounded container to check the launcher and filtering rules.
