# Number allocations, one file per number

Before you use a new syscall number or settings id, claim it here by adding ONE
file named after the number:

    spec/allocations/syscall/112.toml     name = "SYS_MY_THING"
                                          note = "what it does"   (optional)
    spec/allocations/config/0064.toml     name = "MY_SETTING"

Two branches that pick the same number add the same file, so git reports an
add/add conflict on the PR before anything merges, instead of master getting two
`112 =>` arms or two settings sharing an id. Different numbers never conflict.

`scripts/tests/test_allocations.py` checks that every syscall arm in
`kernel/src/syscalls/mod.rs` and every id in `sex_config::id` has its file with
the same name, and that nothing is claimed twice. A number that is no longer
served keeps its file with `status = "retired"` so it is not reused by accident.
`python3 scripts/tests/test_allocations.py --next syscall` prints the lowest free
number above the highest in use.
