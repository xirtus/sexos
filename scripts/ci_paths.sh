#!/usr/bin/env bash
# ci_paths.sh JOB EVENT [BASE] — does this change need CI job JOB? Prints true or false.
# ci_paths.sh --skips EVENT [BASE] — the narrowed jobs this change does not need, one
#   line, comma separated with a comma at each end (",a,b," or ","), for `contains()`
#   in ci.yml.
#
# For heavy jobs whose inputs are narrow (scripts/ci_paths.conf lists the path patterns
# per job). Only pull requests are narrowed: every other event (master push, nightly,
# manual) needs every job, so the nightly full run still runs them all and catches
# anything a pattern missed. A job with no patterns, or a diff that cannot be read, is
# needed.
#
# Two kinds of job in the conf:
#   plain patterns (llvm-sexos)  the job is needed only when a changed file matches one
#   +/- patterns (system jobs)   per changed file the first matching line decides (+
#                                needs the job, - does not); a file no line matches
#                                needs it. The job is needed when any changed file does.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
CONF=${CI_PATHS_CONF:-scripts/ci_paths.conf}
shopt -s extglob globstar

changed_files() {
  mapfile -t changed < <(git diff --no-renames --name-only "${1:-HEAD^1}" HEAD) || return 1
  [[ ${#changed[@]} -gt 0 ]]
}

# needs JOB: 0 (needed) or 1 (not needed), from the conf and ${changed[@]}.
needs() {
  local job=$1 path pat line
  mapfile -t pats < <(awk -v j="$job" '$1 == j { print $2 }' "$CONF")
  [[ ${#pats[@]} -gt 0 ]] || return 0
  if [[ ${pats[0]} == [+-]* ]]; then
    for path in "${changed[@]}"; do
      line=+
      for pat in "${pats[@]}"; do
        # shellcheck disable=SC2053  # the pattern is a glob on purpose
        if [[ "$path" == ${pat:1} ]]; then line=${pat:0:1}; break; fi
      done
      if [[ $line == + ]]; then echo "[ci.paths] $job: $path" >&2; return 0; fi
    done
    echo "[ci.paths] $job: every one of ${#changed[@]} changed files leaves it out" >&2
    return 1
  fi
  for path in "${changed[@]}"; do
    for pat in "${pats[@]}"; do
      # shellcheck disable=SC2053
      if [[ "$path" == $pat ]]; then echo "[ci.paths] $job: $path" >&2; return 0; fi
    done
  done
  echo "[ci.paths] $job: none of ${#changed[@]} changed files are its inputs" >&2
  return 1
}

if [[ ${1:-} == --skips ]]; then
  event="${2:?usage: ci_paths.sh --skips EVENT [BASE]}"
  out=","
  if [[ "$event" == pull_request ]] && changed_files "${3:-}"; then
    for job in $(awk '!/^#/ && NF >= 2 { print $1 }' "$CONF" | awk '!seen[$0]++'); do
      needs "$job" || out+="$job,"
    done
  fi
  echo "$out"
  exit 0
fi

job="${1:?usage: ci_paths.sh JOB EVENT [BASE]}"; event="${2:?usage: ci_paths.sh JOB EVENT [BASE]}"
[[ "$event" == pull_request ]] || { echo true; exit 0; }
changed_files "${3:-}" || { echo true; exit 0; }
if needs "$job"; then echo true; else echo false; fi
