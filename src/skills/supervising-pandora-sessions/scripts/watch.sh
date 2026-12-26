#!/usr/bin/env bash
# Waits until a session needs the supervisor, prints why and exits. Run it in the background, again after each event.
# Usage: watch.sh STATE_DIR SESSION...   (STATE_DIR remembers what was already reported)
#
# Reports: each new status line other than WORKING, changed questions (whatever the status), a container or Claude
# window that is gone, and a screen that has not changed for STALL_SECONDS (default 600) while WORKING.
set -uo pipefail # no -e: a failed probe of one session must not end the watch
. "$(dirname "$0")/lib.sh"
state="${1:?usage: watch.sh STATE_DIR SESSION...}"; shift
mkdir -p "$state" || exit 1

saved() { cat "$state/$1" 2>/dev/null; }
save() { printf '%s\n' "$2" > "$state/$1"; }
report() { echo "$1: $2"; found=1; }
report_once() { # session, problem ("" when there is none), text
  if [ -n "$2" ] && [ "$(saved "$1.problem")" != "$2" ]; then report "$1" "$3"; fi
  save "$1.problem" "$2"
}

check() {
  local s="$1" status new line questions window screen stall_hash stall_since
  if ! status="$(in_box "$s" 'cat ~/supervisor/status 2>/dev/null || true' < /dev/null 2>/dev/null)" \
    || ! questions="$(in_box "$s" 'cat ~/supervisor/questions.md 2>/dev/null || true' < /dev/null 2>/dev/null)"; then
    report_once "$s" down "container not reachable"
    return
  fi

  # The status file is a log. Everything after what was seen is new; so is all of it if it was rewritten.
  if [ "$status" != "$(saved "$s.status")" ]; then
    new="${status#"$(saved "$s.status")"}"
    while IFS= read -r line; do
      case "$line" in "" | WORKING*) ;; *) report "$s" "$line" ;; esac
    done <<< "$new"
    save "$s.status" "$status"
  fi
  if [ "$questions" != "$(saved "$s.questions")" ]; then
    [ -z "$questions" ] || report "$s" "questions changed (status.sh $s)"
    save "$s.questions" "$questions"
  fi

  window="$(window_of "$s")"
  if [ -z "$window" ]; then report_once "$s" window "its Claude window is gone (pandora resume $s)"; return; fi
  case "$(tail -n 1 <<< "$status")" in WORKING* | "") ;; *) report_once "$s" "" ""; return ;; esac
  screen="$(tmux capture-pane -p -t "$window" 2>/dev/null | cksum)"
  read -r stall_since stall_hash <<< "$(saved "$s.screen")"
  if [ "$stall_hash" != "$screen" ]; then
    save "$s.screen" "$(date +%s) $screen"
    report_once "$s" "" ""
  elif [ $(($(date +%s) - stall_since)) -ge "${STALL_SECONDS:-600}" ]; then
    report_once "$s" stalled "no activity on its screen"
  fi
}

while :; do
  found=
  for session in "$@"; do check "$session"; done
  [ -z "$found" ] || exit 0
  sleep "${POLL_SECONDS:-15}"
done
