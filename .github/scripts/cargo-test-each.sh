#!/bin/bash
# Usage: .github/scripts/cargo-test-each.sh [--shard <k>/<n>] [--skips <file> | --only <file>] <package>... [-- <test binary args>]
# Runs the tests of each package one test binary at a time (the library's unit tests, every
# integration test, then the doctests) and deletes each binary after its run. ide-host and ide-gpui
# have some 80 test binaries each, of several hundred MB; all of them at once need more disk than a
# GitHub-hosted runner has. Keeps going after a failure and exits non-zero if any target failed.
# --skips names tests not to run, one per line: `<package>:<target> <test>` (target `lib` for the
# unit tests, else the test file's name); `#` starts a comment.
# --only runs just those names, for the macOS job that covers the Linux exclusions.
# --shard k/n runs every n-th test target, starting with the k-th, so n jobs share the targets.
set -uo pipefail

# jq.exe on Windows ends its lines with CRLF.
case "${OSTYPE:-}" in
  msys* | cygwin*) jq() { command jq "$@" | tr -d '\r'; } ;;
esac

shard=1 shards=1
if [ "${1:-}" = --shard ]; then
  if ! [[ "${2:-}" =~ ^([1-9][0-9]*)/([1-9][0-9]*)$ ]] || [ "${BASH_REMATCH[1]}" -gt "${BASH_REMATCH[2]}" ]; then
    echo "::error::--shard takes <k>/<n> with 1 <= k <= n"
    exit 1
  fi
  shard=${BASH_REMATCH[1]} shards=${BASH_REMATCH[2]}
  shift 2
fi
target_index=0
# in_shard: whether the next test target belongs to this shard.
in_shard() {
  target_index=$((target_index + 1))
  [ $(((target_index - 1) % shards + 1)) -eq "$shard" ]
}
skips_file=
only=false
if [ "${1:-}" = --skips ] || [ "${1:-}" = --only ]; then
  [ "$1" = --only ] && only=true
  skips_file=${2:?missing test list}
  [ -r "$skips_file" ] || { echo "::error::cannot read $skips_file"; exit 1; }
  shift 2
fi
pkgs=()
while [ $# -gt 0 ] && [ "$1" != -- ]; do pkgs+=("$1"); shift; done
[ "${1:-}" = -- ] && shift
args=("$@")

if $only && [ ${#args[@]} -ne 0 ]; then
  echo "::error::--only takes no additional filters"
  exit 1
fi
if [ ${#pkgs[@]} -eq 0 ]; then
  echo "::error::provide a package to test"
  exit 1
fi
if $only; then
  # A misspelled package or a broken record must not silently leave macOS green.
  if ! awk -v packages="${pkgs[*]}" '
    BEGIN { split(packages, names, " "); for (i in names) wanted[names[i]] = 1 }
    { sub(/#.*/, "") }
    NF {
      split($1, key, ":")
      if (NF != 2 || !(key[1] in wanted) || $1 !~ /^[^:]+:[^:]+$/) {
        print "::error::unexpected test entry on line " NR ": " $0
        exit 1
      }
      count++
    }
    END { if (!count) { print "::error::empty test selection"; exit 1 } }
  ' "$skips_file"; then exit 1; fi
fi
meta=$(cargo metadata --locked --format-version 1 --no-deps) || exit 1
failed=()

# The libtest options among the test binary arguments, without the test name filters.
test_flags() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --skip | --test-threads | --format | --color | --logfile | --shuffle-seed | -Z) printf '%s\n' "$1" "${2:-}"; shift ;;
      -*) printf '%s\n' "$1" ;;
    esac
    shift
  done
}

run() { # <package> <target> <cargo target flags...>
  local pkg=$1 target=$2
  shift 2
  in_shard || return 0
  local skip=()
  if [ -n "$skips_file" ]; then
    local name
    while read -r name; do skip+=("$name"); done < <(
      sed 's/#.*//' "$skips_file" | awk -v k="$pkg:$target" '$1 == k { print $2 }')
    if $only && [ ${#skip[@]} -eq 0 ]; then return; fi
  fi
  echo "::group::$pkg $*"
  local out exes
  if ! out=$(cargo test --locked -p "$pkg" "$@" --no-run --message-format=json-render-diagnostics |
    jq -r 'select(.reason == "compiler-artifact" and .executable != null and .profile.test) | .executable'); then
    failed+=("$pkg $* (build)")
    echo "::endgroup::"
    return
  fi
  local run_args=("${args[@]}")
  if [ ${#skip[@]} -gt 0 ]; then
    $only || echo "skipped: ${skip[*]}"
    # A skip names one test, not every test that contains it, but libtest's --exact would also make the
    # caller's filters exact: list the tests the caller's arguments select, then run those not skipped by name.
    local listed keep=() name
    if ! listed=$(cargo test --locked -q -p "$pkg" "$@" -- --list --format terse "${args[@]}" 2>/dev/null); then
      failed+=("$pkg $* (list)")
      echo "::endgroup::"
      return
    fi
    while read -r name; do
      [ -n "$name" ] || continue
      if printf '%s\n' "${skip[@]}" | grep -qxF -- "$name"; then
        $only && keep+=("$name")
      elif ! $only; then
        keep+=("$name")
      fi
    done < <(sed -n 's/: test$//p' <<< "$listed")
    if $only && [ ${#keep[@]} -ne ${#skip[@]} ]; then
      echo "::error::missing or duplicate test in $pkg:$target: expected ${skip[*]}, found ${keep[*]}"
      failed+=("$pkg $* (selection)")
    fi
    if [ ${#keep[@]} -eq 0 ]; then
      echo "no tests left to run"
      [ -n "$out" ] && mapfile -t exes <<< "$out" && rm -f -- "${exes[@]}"
      echo "::endgroup::"
      return
    fi
    mapfile -t run_args < <(test_flags "${args[@]}")
    run_args+=(--exact "${keep[@]}")
  fi
  cargo test --locked -p "$pkg" "$@" -- "${run_args[@]}" || failed+=("$pkg $*")
  mapfile -t exes <<< "$out"
  [ -n "$out" ] && rm -f -- "${exes[@]}"
  echo "::endgroup::"
}

for pkg in "${pkgs[@]}"; do
  kinds=$(jq -r --arg p "$pkg" '.packages[] | select(.name == $p) | .targets[] | "\(.kind | join(",")) \(.name)"' <<< "$meta")
  [ -n "$kinds" ] || { echo "::error::no package $pkg"; exit 1; }
  if $only; then
    while read -r target; do
      if [ "$target" = lib ]; then run "$pkg" lib --lib
      else run "$pkg" "$target" --test "$target"; fi
    done < <(sed 's/#.*//' "$skips_file" | awk -v p="$pkg" 'index($1, p ":") == 1 {print substr($1, length(p)+2)}' | sort -u)
    continue
  fi
  if grep -Eq '^(lib|rlib|dylib|proc-macro)[ ,]' <<< "$kinds"; then
    run "$pkg" lib --lib
  fi
  while read -r kind name; do
    case "$kind" in
      bin) run "$pkg" "bin:$name" --bin "$name" ;;
      test) run "$pkg" "$name" --test "$name" ;;
    esac
  done <<< "$kinds"
  if grep -Eq '^(lib|rlib)[ ,]' <<< "$kinds" && in_shard; then
    echo "::group::$pkg --doc"
    cargo test --locked -p "$pkg" --doc || failed+=("$pkg --doc")
    echo "::endgroup::"
  fi
done

if [ ${#failed[@]} -gt 0 ]; then
  printf '::error::failed: %s\n' "${failed[@]}"
  exit 1
fi
echo "all test targets of ${pkgs[*]} passed"
