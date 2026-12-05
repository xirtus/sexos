# Zebra pin moved to 8b9c6ec (2026-12-05)

`apps/zebra` now builds Zebra at `8b9c6ec` (was `416374a`): Zebra PRs #17, #18 and #19.

- What changes for SexOS: nothing in the build shape. The Mac GPU (Metal) back end lives in a new crate, `zebra-metal`, that `zebra-cli` depends on only for `target_os = "macos"`; it is in `Cargo.lock` but is not compiled for SexOS.
- Core changes that do reach the SexOS program: `model::Accel` hook (unused without a device), the `A4_64` weight type (MLX 4-bit files made by `zebra import`), and prompt-lookup drafting that asks for a longer match (3, then 4 tokens) after guesses that all missed. Output text is unchanged on the CPU.
- Zebra's own CI builds the SexOS target (`sexos` job) and was green on this commit.
- x17: no proof run yet for this pin; behaviour to check is `zebra run` / `zebra serve` as before.
