# Fetch-resume gate: wait for the "download incomplete" line

`scripts/fetch_resume_gate.py` waited for the `[spindle.fetch.incomplete]` marker and
then looked once for the shell's `fetch: download incomplete ...` line. The shell
prints that line after the marker, so the look could run before the line had been
read from the serial port. It failed that way on PR 1106's run (job 145621958160)
while the same commit passed on the fork.

The gate now waits up to 60 s for the line. Nothing in the system changed.
