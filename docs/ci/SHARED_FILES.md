# Shared files: how to change them without clashing

Many threads merge into master at once. These files are touched by nearly every
PR; each now has a way to change it that two branches can do in parallel.

| File | What you do | Why it no longer conflicts |
|------|-------------|----------------------------|
| `scripts/self_wait_pins.py` | Review the change, then `python3 scripts/self_wait_pin.py add KIND PATH "why"` (KIND: `timed`, `observer`, `acpi`). `python3 scripts/self_wait_pin.py check` prints the exact command for every stale pin. Never edit a hash by hand. | One pin per line, `merge=union`. Timed-wait, passive-observer and ACPI cohort pins all live here now (they used to be tables inside `check_self_wait.py` whose closing `))` conflicted on every add). |
| `spec/kernel_budget/` | A PR that moves the kernel code budget adds ONE file `YYYY-MM-DD-topic.toml` with `change = -N` (lowered) or `change = +N` (raised, with the reason it cannot be a server) and `reason = "..."`. | The budget is the base file plus every change file, so there is no shared number or table row. |
| `spec/abi_inputs.sha256` | Run `scripts/update_abi_hashes.sh` after a deliberate ABI change. When you merge master, run `scripts/merge_master.sh`: it regenerates this file from the merged inputs. | It is derived data: one line per input, and the merge helper recomputes it instead of you choosing a side. |
| `Cargo.lock` | `scripts/merge_master.sh` takes master's lock and lets cargo add your branch's new workspace members, without upgrading anything. | Derived data again. |
| Syscall numbers, `sex_config::id` settings ids | Claim the number first: add `spec/allocations/syscall/NNN.toml` or `spec/allocations/config/NNNN.toml` with `name = "..."` (`python3 scripts/tests/test_allocations.py --next syscall` gives the next free one). | Two branches that take the same number add the same file: git shows an add/add conflict on the PR, not a broken master. Different numbers never touch. |
| `docs/handoff/ledger/` | One new file per change, `YYYY-MM-DD-topic.md`. | New files never conflict. The old single ledger file is `merge=union`. |

## Merging master into your branch

    scripts/merge_master.sh            # origin master

It merges, settles the derived files above, commits, and then lists any stale
self-wait pins (those need your review, so it never re-pins on its own). If any
other file conflicts it lists it and stops without committing: fix those, run
`scripts/update_abi_hashes.sh` if it says so, and commit.

## Still hand-merged (known)

- `Cargo.toml` workspace `members` and `sexos_build_spec.toml` stages: add your
  line in alphabetical position, not at the end of the list, so two additions
  land in different hunks.
- `sex_config::id` itself still ends in one list, so two new ids both append
  there; the claim files make sure they never get the same number.
- PDX opcodes are per protocol and per service file; program catalog rows belong
  to the program window thread. Neither has a registry yet.
