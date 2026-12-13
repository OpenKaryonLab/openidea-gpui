#!/bin/bash
# Usage: .github/scripts/app-smoke.sh <openidea-gpui executable> <evidence dir>
# The Linux and macOS counterpart of packaging/windows/smoke.ps1: opens a generated Rust project in the
# release app with all project and IDE data isolated, runs it with Ctrl+R, opens the terminal with
# Alt+F12 and runs a command there, and saves a screenshot after each step. Linux: under an X server
# (DISPLAY), keys with xdotool. macOS: keys with System Events, screenshots with screencapture.
set -euo pipefail
exe=$1 evidence=$2
os=$(uname -s)
mkdir -p "$evidence"
evidence=$(cd "$evidence" && pwd)
root=$(mktemp -d "${RUNNER_TEMP:-/tmp}/openidea-smoke.XXXXXX")
project="$root/Rust Sample"
mkdir -p "$project/src" "$root/data" "$root/config"
# Trust only this generated, dependency-free fixture in the disposable data directory.
printf '{"projects": ["%s"], "locations": [], "restricted": []}\n' "$project" > "$root/data/project-trust.json"
printf '[package]\nname = "sample"\nversion = "0.1.0"\n' > "$project/Cargo.toml"
cat > "$project/src/main.rs" <<'EOF'
fn main() {
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/run.txt"), "rust-ok").unwrap();
    println!("Hello from the Rust sample");
}
EOF

shot() { # <name>
  sleep 0.5
  if [ "$os" = Darwin ]; then screencapture -x "$evidence/$1.png"; else import -window root "$evidence/$1.png"; fi
  echo "screenshot $1"
}

keys() { # <xdotool key names>...
  if [ "$os" = Darwin ]; then
    local key
    for key in "$@"; do
      case "$key" in
        ctrl+r) osascript -e 'tell application "System Events" to keystroke "r" using control down' ;;
        alt+F12) osascript -e 'tell application "System Events" to key code 111 using option down' ;;
        Return) osascript -e 'tell application "System Events" to key code 36' ;;
        *) echo "no macOS key for $key" >&2; return 1 ;;
      esac
    done
  else
    xdotool key --clearmodifiers "$@"
  fi
}

type_text() { # <text>
  if [ "$os" = Darwin ]; then
    osascript -e "on run argv" -e 'tell application "System Events" to keystroke (item 1 of argv)' -e "end run" "$1"
  else
    xdotool type --delay 40 "$1"
  fi
}

wait_for() { # <seconds> <what> <command...>
  local seconds=$1 what=$2
  shift 2
  local end=$((SECONDS + seconds))
  until "$@"; do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "::error::OpenIDEA exited while waiting for $what"
      return 1
    fi
    if [ $SECONDS -ge $end ]; then
      echo "::error::timed out waiting for $what"
      return 1
    fi
    sleep 0.5
  done
  echo "verified $what"
}

window=
find_window() {
  if [ "$os" = Darwin ]; then
    [ "$(osascript -e "tell application \"System Events\" to count windows of (first process whose unix id is $pid)" 2>/dev/null)" -gt 0 ] 2>/dev/null
  else
    window=$(xdotool search --onlyvisible --name 'Rust Sample' 2>/dev/null | head -1)
    [ -n "$window" ]
  fi
}

focus() {
  if [ "$os" = Darwin ]; then
    osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $pid) to true"
  else
    # No window manager: give the window the input focus directly.
    xdotool windowfocus --sync "$window"
  fi
}

file_is() { [ -f "$1" ] && [ "$(tr -d '\r\n' < "$1")" = "$2" ]; }

OPENIDEA_GPUI_CONFIG_DIR="$root/config" OPENIDEA_GPUI_DATA_DIR="$root/data" CARGO_NET_OFFLINE=true \
  CARGO_TARGET_DIR="$root/target" RUST_LOG="${RUST_LOG:-info}" \
  "$exe" "$project" "$project/src/main.rs" > "$evidence/app.log" 2>&1 &
pid=$!
cleanup() {
  status=$?
  [ $status -eq 0 ] || shot 99-failure || true
  if kill -0 "$pid" 2>/dev/null; then
    kill "$pid" 2>/dev/null || true
    for _ in $(seq 20); do kill -0 "$pid" 2>/dev/null || break; sleep 0.5; done
    kill -9 "$pid" 2>/dev/null || true
  fi
  exit $status
}
trap cleanup EXIT

wait_for 90 'the Rust project window' find_window
focus
# The project title appears before Cargo run configurations have been discovered.
sleep 8
shot 01-project
keys ctrl+r
wait_for 180 'Ctrl+R running the Rust sample' file_is "$project/run.txt" rust-ok
shot 02-run
keys alt+F12
sleep 4
type_text 'echo $TERM_PROGRAM > terminal.txt'
keys Return
wait_for 30 'Alt+F12 and command execution in the project terminal' file_is "$project/terminal.txt" OpenIDEA
shot 03-terminal
