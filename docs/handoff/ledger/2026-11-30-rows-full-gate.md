# 2026-11-30 Gate: every program row in use, closed together, opened again

- Why: on the x17 (test 59, which carried K1e part 1 with other changes) about twenty
  program windows filled every row, all were closed, and nothing opened afterwards. The
  log of that boot was lost. No gate filled every row: `program_pool_gate.py` opens six
  and waits for each release before the next close.
- Added `scripts/program_rows_full_gate.py`, run twice in the `views` job on 4 cores
  with 6 GiB (rows past the eighth need a roomy machine until pixel pages are lazy). It
  starts a program on every catalogued row (16), closes each window without waiting for
  any release, requires `[app.private.retired]` for every run, and starts again on the
  released rows; then one more start. First with the image's `hello` from the launcher,
  two rounds. Then as on the x17: `run stdhello alpha beta` typed into Spindle 16 times
  (read from the disk by Files, own console window), three more starts refused with
  `no_free_row` while every row is in use, all closed, one more start.
- It fails on `[service.hung]`, on a refusal for want of a row that was not asked for,
  and on any wait that runs out, and then prints the lifecycle lines of the rows that
  did not finish (exit notices, acks, rebirths, Shell refusals, slow services).
- Not a fix: it is the reproduction, and stays as the regression gate for the lifecycle
  rework (K2a/b).
