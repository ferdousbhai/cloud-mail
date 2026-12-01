#!/bin/sh
# What the Cloudmail widget runs to learn how the mail stands: the two questions it has, asked of the `cloudmail`
# command, which is what talks to the mail (the widget itself reaches nothing). It takes no arguments and nothing
# from the widget.
#
#   check.sh
#
# Says `missing` where there is no cloudmail. Else, for the unread threads of the Inbox and then, if that worked,
# for the senders waiting in the Screener, four parts, each ended by the byte 0x1E (which cloudmail's JSON never
# holds raw): what the command printed, its exit status, what it said on stderr (its error, as JSON), and a line end.
set -u

command -v cloudmail >/dev/null 2>&1 || { echo missing; exit 0; }

# A command that hangs is stopped: the bar asks again later.
ask() {
  { said=$(timeout 60 cloudmail "$@" --json 2>&1 >&3 3>&-); status=$?; } 3>&1
  printf '\036%s\036%s\036\n' "$status" "$(printf '%s' "$said" | head -c 4000)"
  return "$status"
}

ask inbox --unread --limit 100 || exit 0
ask screener
exit 0
