#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Merge the latest master into the current branch and settle the shared files
# that are derived from other files, so nobody hand-merges a hash table:
#
#   spec/abi_inputs.sha256  regenerated (scripts/update_abi_hashes.sh) from the
#                           merged ABI inputs, once those merged cleanly
#   Cargo.lock              master's copy, then cargo re-adds this branch's
#                           workspace members without upgrading anything
#
# Self-wait pins and the feature ledger merge by themselves (merge=union), and
# the kernel budget is one file per change (spec/kernel_budget/), so they never
# conflict. Anything else that conflicts is listed and left for you; nothing is
# committed then. Afterwards it reports stale self-wait pins, which need a
# review before `scripts/self_wait_pin.py add` (it never re-pins by itself).
#
#   scripts/merge_master.sh [remote] [branch]     defaults: origin master
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
remote="${1:-origin}"; base="${2:-master}"
[[ -z "$(git status --porcelain --untracked-files=no)" ]] || { echo "commit or stash your changes first" >&2; exit 2; }
git fetch -q "$remote" "$base"
if git merge --no-edit --no-ff "$remote/$base" >/dev/null 2>&1; then
  echo "merged $remote/$base cleanly"
else
  mapfile -t conflicted < <(git diff --name-only --diff-filter=U)
  left=()
  abi=0
  for f in "${conflicted[@]}"; do
    case "$f" in
      spec/abi_inputs.sha256) git checkout --theirs -- "$f"; abi=1 ;;
      Cargo.lock)
        git checkout --theirs -- Cargo.lock
        cargo metadata --format-version 1 --offline >/dev/null 2>&1 || cargo metadata --format-version 1 >/dev/null
        git add Cargo.lock; echo "Cargo.lock: master's copy plus this branch's members" ;;
      *) left+=("$f") ;;
    esac
  done
  if (( ${#left[@]} )); then
    [[ $abi = 1 ]] && echo "spec/abi_inputs.sha256: after fixing the files below, run scripts/update_abi_hashes.sh"
    printf 'resolve by hand, then commit:\n'; printf '  %s\n' "${left[@]}"
    exit 1
  fi
  if [[ $abi = 1 ]]; then
    scripts/update_abi_hashes.sh; git add spec/abi_inputs.sha256
  fi
  git commit -q --no-edit
  echo "merged $remote/$base; derived files regenerated"
fi
python3 scripts/self_wait_pin.py check || echo "(review the change, then run the add command above and commit)"
