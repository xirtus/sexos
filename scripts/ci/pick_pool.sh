#!/usr/bin/env bash
# pick_pool.sh — which runner pool has the most free job slots right now.
# Prints `Xaebia/sexos` or `xirtus/sexos-surculus` (the overflow fork), then the
# free/total slots of each on stderr. Use it to choose where to push a test/x17-*
# branch or start a fork gate: `git push $(...)`.  Needs `gh`.
# Pool sizes: Xaebia (GitHub Team, public repo) 60, the fork (personal) 20;
# override with XAEBIA_SLOTS / FORK_SLOTS.
set -euo pipefail
busy() {
  local repo=$1 n=0 id
  for s in in_progress queued; do
    for id in $(gh api "repos/$repo/actions/runs?status=$s&per_page=100" --jq '.workflow_runs[].id'); do
      n=$((n + $(gh api "repos/$repo/actions/runs/$id/jobs?per_page=100" --jq '[.jobs[]|select(.status!="completed")]|length')))
    done
  done
  echo "$n"
}
xs=${XAEBIA_SLOTS:-60}; fs=${FORK_SLOTS:-20}
xb=$(busy Xaebia/sexos); fb=$(busy xirtus/sexos-surculus)
xf=$((xs - xb)); ff=$((fs - fb))
echo "Xaebia/sexos free $xf of $xs (busy or queued $xb); xirtus/sexos-surculus free $ff of $fs (busy or queued $fb)" >&2
if [ "$ff" -gt "$xf" ]; then echo xirtus/sexos-surculus; else echo Xaebia/sexos; fi
