#!/usr/bin/env bash
# A picture of the bar widget and its card, for the README and the plugin marketplace (preview.png): drawn with no
# display on the Omarchy shell's own components and the theme of the day, from made-up mail only. The `cloudmail`
# it asks is the script's own stand-in, in a runtime directory of its own: no real mail is read, and the running
# shell and its bar are never touched.
#
#   tests/plugin/preview.sh [out.png]        # preview.png at the repository's root unless named
#
# The picture is 1600 pixels wide (CLOUDMAIL_PREVIEW_SCALE=4 pixels for each one of the bar's).
# Needs an Omarchy (its shell's components), quickshell and jq.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$here/../..
out=$(realpath -m "${1:-$root/preview.png}")
real=${OMARCHY_SHELL_DIR:-/usr/share/omarchy/shell}
[ -d "$real/Ui" ] || { echo "preview: no Omarchy shell at $real" >&2; exit 1; }
for tool in jq; do
  command -v "$tool" >/dev/null || { echo "preview: $tool is required" >&2; exit 1; }
done
qs=$(command -v qs || command -v quickshell) || { echo "preview: quickshell is required" >&2; exit 1; }

# Short: Quickshell puts a socket under the runtime directory, and a socket's path has little room.
work=$(mktemp -d /tmp/cloudmail-look.XXXXXX)
broadway=
cleanup() {
  [ -z "$broadway" ] || kill "$broadway" 2>/dev/null || true
  rm -rf "${work:?}"
}
trap cleanup EXIT
mkdir -p "$work/shell" "$work/run" "$work/bin" "$work/mail"
chmod 700 "$work/run"
for part in "$real"/*; do
  [ "$(basename "$part")" = shell.qml ] || ln -s "$part" "$work/shell/$(basename "$part")"
done
cp "$here/preview.qml" "$work/shell/shell.qml"
cp -r "$root/plugin" "$work/shell/plugin"

# The made-up mail: three unread threads and one sender waiting, as `cloudmail inbox` and `cloudmail screener`
# print them. Nobody here exists.
thread() { # name email subject last_at
  jq -cn --arg name "$1" --arg email "$2" --arg subject "$3" --argjson at "$4" \
    '{id: "t_\($at)", subject: $subject, folder: "inbox", from: {name: $name, email: $email}, unread: true, last_at: $at}'
}
envelope() { jq -n --argjson data "$1" '{ok: true, data: $data, summary: "", breadcrumbs: [], meta: {}}'; }
envelope "[$(thread 'Dana Lee' dana@example.com 'Lunch on Thursday?' 3000),$(thread 'Northwind Billing' billing@example.org 'Your invoice for November' 2000),$(thread 'Book Club' club@example.net 'November pick: The Left Hand of Darkness' 1000)]" \
  >"$work/mail/inbox.json"
envelope '[{"email":"new@example.com","name":null,"thread_count":1,"last_at":1}]' >"$work/mail/screener.json"
cat >"$work/bin/cloudmail" <<STANDIN
#!/bin/sh
case \$1 in inbox|screener) cat "$work/mail/\$1.json" ;; *) exit 9 ;; esac
STANDIN
chmod +x "$work/bin/cloudmail"
# The widget's path holds what check.sh needs and the stand-in, nothing else.
for tool in sh timeout head cat; do ln -s "$(command -v "$tool")" "$work/bin/$tool"; done

# A Quickshell built with GTK exits where GTK finds no display: it gets a broadway display of its own.
gdk=()
if command -v broadwayd >/dev/null; then
  XDG_RUNTIME_DIR="$work/run" broadwayd :48 >/dev/null 2>&1 &
  broadway=$!
  gdk=(GDK_BACKEND=broadway BROADWAY_DISPLAY=:48)
fi
rm -f "$out"
# The home stays, for the theme of the day; nothing is written to it.
timeout 40 env -u WAYLAND_DISPLAY -u DISPLAY XDG_RUNTIME_DIR="$work/run" PATH="$work/bin" CLOUDMAIL_PREVIEW_OUT="$out" \
  CLOUDMAIL_PREVIEW_SCALE="${CLOUDMAIL_PREVIEW_SCALE:-4}" \
  "${gdk[@]}" QT_QPA_PLATFORM=offscreen QT_QPA_PLATFORMTHEME= QT_STYLE_OVERRIDE= \
  "$qs" --no-color -p "$work/shell" >"$work/log" 2>&1 || true
if ! grep -q 'PREVIEW_SAVED ok' "$work/log" || [ ! -s "$out" ]; then
  cat "$work/log" >&2
  echo "preview: the widget did not draw" >&2
  exit 1
fi
grep -E 'WARN|ERROR' "$work/log" | grep -F "$work/shell/plugin" >&2 || true
echo "picture: $out"
