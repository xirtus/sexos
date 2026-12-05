#!/usr/bin/env bash
# ci_paths.sh JOB EVENT [BASE] — does this change need CI job JOB? Prints true or false.
#
# For heavy jobs whose inputs are narrow (scripts/ci_paths.conf lists the path
# patterns per job). Only pull requests are narrowed: every other event (master
# push, nightly, manual) prints true, so the nightly full run still runs every
# job and catches anything a pattern missed. A job with no patterns, or a diff
# that cannot be read, prints true.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
job="${1:?usage: ci_paths.sh JOB EVENT [BASE]}"; event="${2:?usage: ci_paths.sh JOB EVENT [BASE]}"
[[ "$event" == pull_request ]] || { echo true; exit 0; }
mapfile -t pats < <(awk -v j="$job" '$1 == j { print $2 }' scripts/ci_paths.conf)
[[ ${#pats[@]} -gt 0 ]] || { echo true; exit 0; }
mapfile -t changed < <(git diff --no-renames --name-only "${3:-HEAD^1}" HEAD) || { echo true; exit 0; }
[[ ${#changed[@]} -gt 0 ]] || { echo true; exit 0; }
shopt -s extglob globstar
for path in "${changed[@]}"; do
  for pat in "${pats[@]}"; do
    # shellcheck disable=SC2053  # the pattern is a glob on purpose
    if [[ "$path" == $pat ]]; then echo "[ci.paths] $job: $path" >&2; echo true; exit 0; fi
  done
done
echo "[ci.paths] $job: none of ${#changed[@]} changed files are its inputs" >&2
echo false
