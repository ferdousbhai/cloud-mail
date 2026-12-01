#!/bin/bash
# What the Cloudmail card runs to open the app: for a click on a thread, for "Open Cloudmail" (which the card has
# when it lists no thread), and for "Open Screener". The app is one process: started again it shows the window it has, and a window that is open already is
# brought forward first, since the compositor does not let a program take the focus by itself.
#
#   open.sh app|screener
#
# One of those two words and nothing else is read from the card: no sender, subject or id ever reaches a command.
# `cloudmail:screener` asks the app for its Screener; a Cloudmail that does not know the link yet opens as it was instead.
set -u

have() { command -v "$1" >/dev/null 2>&1; }

case ${1:-} in
  app) link=() ;;
  screener) link=(cloudmail:screener) ;;
  *)
    echo "open.sh: app or screener, not '${1:-}'" >&2
    exit 2
    ;;
esac

have cloudmail || { echo "open.sh: cloudmail is not installed" >&2; exit 1; }

# The window whose app id is exactly cloudmail, as Omarchy's own launch-or-focus brings one forward.
if have hyprctl && have jq; then
  window=$(hyprctl clients -j 2>/dev/null | jq -r 'first(.[] | select(.class == "cloudmail") | .address) // empty' 2>/dev/null)
  if [[ $window =~ ^0x[0-9a-f]+$ ]]; then
    hyprctl dispatch "hl.dsp.focus({ window = \"address:$window\" })" >/dev/null 2>&1 \
      || hyprctl dispatch focuswindow "address:$window" >/dev/null 2>&1
  fi
fi

launch=()
have uwsm-app && launch=(uwsm-app --)
exec setsid "${launch[@]}" cloudmail open "${link[@]}"
