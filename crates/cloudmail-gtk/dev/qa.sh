#!/usr/bin/env bash
set -Eeuo pipefail

# Cloudmail's QA: runs the app, built with feature `qa`, through QA scripts against dev/fake-worker's made-up mail,
# each by omui's dev/qa.sh, the one beside the omui Cargo.lock pins (the protocol is in omui's README): a broadway
# display of its own, a private HOME and XDG directories and no session bus. No window opens anywhere visible, nothing
# of the desktop this is run from is read, and no real account is reached. Prints each command with its answer; fails
# when a command fails or GLib logs a warning or a critical. Each script gets a fresh app and worker, so one script's
# moves are not the next one's mail.
# A directory `<script>.state` beside `<script>.jsonl` is what the app finds in its state directory as it starts (a
# draft kept from an earlier run), and a file `<script>.state-after` lists the files that must be there once it has
# quit, one path a line, sorted, with N for each run of digits: a draft's name is the time it was made.
# A file `<script>.args` holds what the app is started with, one argument a line: the links `cloudmail open` hands it.
#
#   dev/qa.sh <app-binary> <script.jsonl>...
# There is no desktop portal on the hidden display: a script answers the file chooser itself (omui's `picker`), with
# a failure or with `attachment.txt`, which omui reads beside the script, dev/qa/attachment.txt.
#
#   CLOUDMAIL_QA_SHOTS=<dir>   where a script's `shot` paths are written (default: a scratch directory, removed)
#   CLOUDMAIL_QA_JOBS=4        how many scripts run at once (default: half the processors)
#   OMUI_QA_TIMEOUT=120        seconds before one script's run is stopped
#   OMUI_QA_BACKTRACE=1        the app runs under gdb, which prints the backtrace of every thread of an app that crashes
(( $# >= 2 )) || { echo "usage: dev/qa.sh <app-binary> <script.jsonl>..." >&2; exit 2; }
app=$(realpath -- "$1")
shift
here=$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
command -v python3 >/dev/null || { echo "qa: python3 is required (dev/fake-worker)" >&2; exit 1; }
# rustup's cargo is often not on PATH. The packages a build has fetched: the runner is the pinned omui's own.
cargo=${CARGO:-$(command -v cargo || echo "$HOME/.cargo/bin/cargo")}
omui=$("$cargo" metadata --manifest-path "$here/../Cargo.toml" --locked --format-version 1 \
    --filter-platform "$("$cargo" -vV | sed -n 's/^host: //p')" |
  python3 -I -c 'import json, sys; print(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"] == "omui"))')
omui_qa=${omui%/*}/dev/qa.sh
[[ -x $omui_qa ]] || { echo "qa: omui's runner is not at $omui_qa" >&2; exit 1; }

root=""
shots=""
shots_root=""
out=""
worker_pid=""
qa_pid=""
runs=()
stop() {
  # Only what this script started: omui's runner stops its app and display as it ends.
  local pid
  for pid in "$qa_pid" "$worker_pid"; do
    [[ -z $pid ]] || kill -TERM "$pid" 2>/dev/null || true
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || true
  done
  qa_pid="" worker_pid=""
  [[ -z $root ]] || rm -rf -- "$root"
  root=""
}
# The scripts run side by side, each in a shell of its own that stops what it started; this one stops those shells.
finish() {
  local pid
  for pid in "${runs[@]}"; do kill -TERM "$pid" 2>/dev/null || true; done
  wait
  [[ -z $out ]] || rm -rf -- "$out"
  [[ -z $shots_root ]] || rm -rf -- "$shots_root"
}
trap 'status=$?; finish; exit "$status"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [[ -n ${CLOUDMAIL_QA_SHOTS:-} ]]; then
  mkdir -p "$CLOUDMAIL_QA_SHOTS"
  shots=$(realpath -- "$CLOUDMAIL_QA_SHOTS")
else
  shots_root=$(mktemp -d /tmp/cloudmail-qa-shots.XXXXXX)
  shots=$shots_root
fi
out=$(mktemp -d /tmp/cloudmail-qa-out.XXXXXX)

run() {
  local script=$1
  # The root omui's runner makes the app's home and XDG directories in (OMUI_QA_ROOT): seeded here, read once it ends.
  root=$(mktemp -d /tmp/cloudmail-qa.XXXXXX)
  mkdir -p "$root/state"
  local seed=${script%.jsonl}.state after=${script%.jsonl}.state-after
  [[ ! -d $seed ]] || cp -r -- "$seed/." "$root/state/"

  # What the app is started with, as `cloudmail open <id>` starts it.
  local args=()
  [[ ! -f ${script%.jsonl}.args ]] || mapfile -t args < "${script%.jsonl}.args"

  python3 "$here/fake-worker" "$root/port" &
  worker_pid=$!
  for _ in {1..50}; do
    [[ -s $root/port ]] && break
    sleep 0.1
  done
  [[ -s $root/port ]] || { echo "qa: the stand-in worker did not start" >&2; return 1; }

  # The worker and its token come from the environment, so neither a config file nor a keyring is looked for. The app
  # runs in the shots directory, where a `shot`'s path is written. In the background, waited for, so that a signal to
  # this script stops the run at once.
  # Broadway has no OpenGL, and WebKit's DMA-BUF renderer warns that it fell back without it, which would fail the run;
  # WebKit's other renderer draws the same message without asking for OpenGL.
  local status=0
  echo "qa: $script"
  env -C "$shots" -u CLOUDMAIL_SCRIPT \
    CLOUDMAIL_API_URL="http://127.0.0.1:$(< "$root/port")" CLOUDMAIL_API_TOKEN=qa WEBKIT_DISABLE_DMABUF_RENDERER=1 \
    OMUI_QA_ROOT="$root" "$omui_qa" "$app" "$script" "${args[@]}" &
  qa_pid=$!
  wait "$qa_pid" || status=$?
  qa_pid=""

  if (( status == 0 )) && [[ -f $after ]]; then
    diff <(cd "$root/state" && find . -type f | sed -E 's|^\./||; s/[0-9]+/N/g' | LC_ALL=C sort) "$after" \
      || { echo "qa: the state directory's files (<) are not those $after lists (>)" >&2; status=1; }
  fi
  return "$status"
}

# Side by side: each script has its own app, worker, display and directories. An app at work keeps most of a processor
# busy and a toast is gone after five seconds whatever the load, so no more run at once than half the processors.
# Longest scripts start first (by line count) so a heavy script never starts late in the tail; output is still printed
# whole, in the exact order given on the command line.
at_once=${CLOUDMAIL_QA_JOBS:-$(( ($(nproc) + 1) / 2 ))}
scripts=("$@")
mapfile -t order < <(
  for index in "${!scripts[@]}"; do
    printf '%d\t%d\n' "$(wc -l < "${scripts[index]}")" "$index"
  done | sort -rnk1,1 -k2,2n | cut -f2
)
for index in "${order[@]}"; do
  script=${scripts[index]}
  while (( $(jobs -rp | wc -l) >= at_once )); do wait -n || true; done
  (
    trap 'status=$?; stop; exit "$status"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    status=0
    run "$(realpath -- "$script")" || status=$?
    stop
    (( status == 0 )) || echo "qa: ${script##*/} failed with status $status"
    echo "$status" > "$out/$index.status"
  ) >"$out/$index" 2>&1 &
  runs[index]=$!
done
# A script's shell that was stopped, or died, left no status: that is a failure too.
failed=0
for index in "${!scripts[@]}"; do
  wait "${runs[index]}" 2>/dev/null || true
  cat -- "$out/$index"
  [[ $(cat -- "$out/$index.status" 2>/dev/null) == 0 ]] || failed=1
done
runs=()
exit "$failed"
