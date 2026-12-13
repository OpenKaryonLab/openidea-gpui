exits=$(mktemp); launched=$(mktemp)
watch() { xcrun simctl spawn 'U1' log stream --style compact --predicate 'process == "runningboardd" AND (eventMessage CONTAINS "termination reported by launchd" OR eventMessage BEGINSWITH "Now tracking process")' >"$exits" 2>/dev/null & watcher=$!; }
watch
unwatch() {
# Once, though a signal's trap and then EXIT both call it: bash 3.2, macOS's sh, exits with 130 instead of
# by the signal when the signal's trap removed the EXIT trap.
[ -z "$unwatched" ] || return 0
unwatched=1
# Reap the log reader even if it ignores TERM. Never let cleanup change the run's status.
kill "$watcher" 2>/dev/null || :
for attempt in 1 2 3 4 5; do
kill -0 "$watcher" 2>/dev/null || break
if [ "$attempt" = 5 ]; then kill -KILL "$watcher" 2>/dev/null || :; else sleep 0.05; fi
done
wait "$watcher" 2>/dev/null || :
rm -f "$exits" "$launched"
}
trap unwatch EXIT
trap 'unwatch; trap - INT; kill -INT $$' INT
trap 'unwatch; trap - TERM; kill -TERM $$' TERM
set -e
SWIFT_DETERMINISTIC_HASHING=1 xcodebuild  build
xcrun simctl bootstatus 'U1' -b >/dev/null
open -a Simulator 2>/dev/null || open -a DeviceHub 2>/dev/null || true
xcrun simctl install 'U1' '/dd/A.app'
set +e
kill -0 $watcher 2>/dev/null || watch
tries=0
while [ ! -s "$exits" ] && [ $tries -lt 10 ]; do sleep 0.2; tries=$((tries + 1)); done
touch "$launched"; tracked=$(grep -cF "Now tracking process: [app<"'dev.example.App'"(" "$exits")
xcrun simctl launch --console-pty --terminate-running-process 'U1' 'dev.example.App' "$@" &
launch=$!
trap 'stopped=1; kill -TERM $launch 2>/dev/null' INT TERM
wait $launch; status=$?
tries=0
while kill -0 $launch 2>/dev/null; do
if [ -z "$stopped" ]; then wait $launch; status=$?; continue; fi
tries=$((tries + 1))
if [ $tries -eq 15 ]; then xcrun simctl terminate 'U1' 'dev.example.App' >/dev/null 2>&1 & fi
if [ $tries -ge 25 ]; then kill -KILL $launch 2>/dev/null; fi
sleep 0.2
done
if [ -n "$stopped" ]; then wait $launch 2>/dev/null; s=$?; [ $s -eq 127 ] || status=$s; fi
if [ "$status" -eq 0 ] && [ -z "$stopped" ]; then
tries=0
while [ "$(grep -cF "Now tracking process: [app<"'dev.example.App'"(" "$exits")" -le "$tracked" ] && [ $tries -lt 25 ] && [ -z "$stopped" ]; do sleep 0.2; tries=$((tries + 1)); done
pid=$(grep -F "Now tracking process: [app<"'dev.example.App'"(" "$exits" | sed -n "$((tracked + 1))p" | sed -n 's/.*>:\([0-9][0-9]*\)].*/\1/p')
while [ -n "$pid" ] && ! grep -qF ">:$pid] termination reported by launchd" "$exits" && [ $tries -lt 25 ] && [ -z "$stopped" ]; do sleep 0.2; tries=$((tries + 1)); done
w=
[ -z "$pid" ] || w=$(grep -F ">:$pid] termination reported by launchd" "$exits" | tail -n 1 | sed -n 's/.*, \([0-9][0-9]*\))$/\1/p')
if [ -z "$stopped" ] && [ -n "$w" ] && [ $((w & 127)) -ne 0 ]; then
sig=$((w & 127)); status=$((128 + sig))
case $sig in
1|2|9|15) echo "App terminated (SIG$(kill -l $sig))" >&2 ;;
*) echo "App crashed (SIG$(kill -l $sig))" >&2
tries=0; report=
while [ -z "$report" ] && [ $tries -lt 50 ] && [ -z "$stopped" ]; do
report=$(find "$HOME/Library/Logs/DiagnosticReports" -name '*.ips' -newer "$launched" -exec grep -lE "\"pid\" *: *$pid[^0-9]" {} + 2>/dev/null | head -n 1)
[ -n "$report" ] || { sleep 0.2; tries=$((tries + 1)); }
done
if [ -n "$report" ]; then echo "Crash report: $report:1" >&2
elif [ -z "$stopped" ]; then echo 'No crash report yet: the simulator writes it to ~/Library/Logs/DiagnosticReports later' >&2; fi ;;
esac
elif [ -z "$stopped" ] && [ -n "$w" ]; then status=$((w >> 8 & 255))
fi
fi
exit $status
