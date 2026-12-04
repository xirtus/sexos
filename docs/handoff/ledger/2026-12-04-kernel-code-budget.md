# Kernel budget counts formatted code (2026-12-04)

Andreas asked for a kernel half its size with every function kept, and whether comments
were being counted. They were: the budget took every non-blank line under `kernel/src`.

Measured on master bd160b7b: 24,251 counted lines = 20,426 code + 3,825 comments. The
code is written squeezed to fit; laid out by rustfmt it is 33,686 code lines.

Change: `scripts/tests/test_kernel_design_guardrails.py` now copies `kernel/src` aside,
runs rustfmt on the copy and counts code lines (`KERNEL_CODE_BUDGET = 34_100`, after the dead-code removal in the same PR). Comments
are free. The kernel source itself is not reformatted here, so open kernel PRs do not
conflict. The Host regressions job adds the rustfmt component before the test.

Next: the goal is 17,000. Each shrink stage lowers the budget in its own PR.
