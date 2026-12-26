#!/usr/bin/env bash
# Sends a message (stdin) to a session's Claude, saved in its container as ~/supervisor/inbox/<time>.md.
# Usage: tell.sh SESSION < message.md
set -euo pipefail
. "$(dirname "$0")/lib.sh"
session="${1:?usage: tell.sh SESSION < message.md}"
window="$(window_of "$session")"
[ -n "$window" ] || { echo "no Claude window for $session (pandora resume $session)" >&2; exit 1; }

file="supervisor/inbox/$(date +%Y%m%d-%H%M%S-%N).md"
in_box "$session" 'mkdir -p ~/supervisor/inbox && cat > ~/"$1" && [ -s ~/"$1" ]' "$file"

# Only a one-line pointer is typed: long or multi-line text is mangled or submitted early by the terminal.
# The pause keeps Enter from being taken as part of a paste.
tmux send-keys -t "$window" -l "SUPERVISOR: read ~/$file and act on it."
sleep 1
tmux send-keys -t "$window" Enter
echo "sent to $session: ~/$file"
