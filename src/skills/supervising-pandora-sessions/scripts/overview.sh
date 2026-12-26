#!/usr/bin/env bash
# Everything needed to pick the work up again: the journal, the sessions and the pull requests. Only reads.
# Usage, from the repository: overview.sh STATE_DIR SESSION...
set -uo pipefail # no -e: show what can be read even if a part fails
dir="$(cd "$(dirname "$0")" && pwd)"
state="${1:?usage: overview.sh STATE_DIR SESSION...}"; shift

echo "##### Journal ($state/journal.md)"
cat "$state/journal.md" 2>/dev/null || echo "(none)"

echo; echo "##### Sessions"
pandora list
for session in "$@"; do
  if [ "$(docker inspect -f '{{.State.Running}}' "pandora-$session" 2>/dev/null)" = true ]; then
    bash "$dir/status.sh" "$session"
  else
    echo "=== $session (not running; as the watcher last saw it)"
    tail -n 1 "$state/$session.status" 2>/dev/null || echo "(nothing saved)"
    cat "$state/$session.questions" 2>/dev/null
  fi
done

# The head commit is what to compare with the journal's "Commit reviewed".
echo; echo "##### Open pull requests"
gh pr list --limit 100 --json number,title,headRefName,baseRefName,headRefOid,isDraft,mergeable,updatedAt,statusCheckRollup --jq '
  .[] | "#\(.number) \(.headRefOid[0:7]) \(.headRefName) -> \(.baseRefName)\(if .isDraft then " (draft)" else "" end)"
    + " | \(.mergeable) | CI: \([.statusCheckRollup[] | .conclusion // .status // .state] | map(if . == "" then "RUNNING" else . end) | unique | join(","))"
    + " | updated \(.updatedAt) | \(.title)"' || echo "(could not read them)"

echo; echo "##### Last 20 merged"
gh pr list --state merged --limit 20 --json number,title,mergedAt --jq '
  sort_by(.mergedAt) | reverse | .[] | "#\(.number) \(.mergedAt) \(.title)"' || echo "(could not read them)"
