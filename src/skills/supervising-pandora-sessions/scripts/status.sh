#!/usr/bin/env bash
# Prints each session's status line and open questions. Usage: status.sh SESSION...
set -euo pipefail
. "$(dirname "$0")/lib.sh"
for session in "$@"; do
  echo "=== $session"
  in_box "$session" 'tail -n 1 ~/supervisor/status 2>/dev/null || echo "(no status yet)"
    if [ -s ~/supervisor/questions.md ]; then echo "--- questions"; cat ~/supervisor/questions.md; fi' < /dev/null \
    || echo "(container not reachable: pandora list)"
done
