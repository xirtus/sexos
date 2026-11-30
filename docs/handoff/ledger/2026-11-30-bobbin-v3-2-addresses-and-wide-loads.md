# 2026-11-30 Bobbin V3.2: addresses from the constant bank, 16-byte loads

matvec_q4k is now level with ptxas -O3 (loop unrolling on) on everything except registers:

| Measure | Bobbin vs ptxas -O3 |
|---|---|
| Instructions | 1.02x |
| Hot-loop instructions | 1.04x |
| Issue cycles | 0.80x |
| Latency | 0.99x |
| Registers | 48 vs 39 |

Register counts dropped in every Zebra kernel:

| Kernel | Before | After |
|---|---|---|
| rms_norm | 16 | 12 |
| rope | 14 | 10 |
| softmax | 12 | 9 |

## What changed

- **Bases from the constant bank** (`sm86.rs`, `lower.rs`):
  - New op `ImadWideCb`: `IMAD.WIDE.U32 d, a, b, c[0x0][base]`, the c-slot constant form.
  - Its words match ptxas 13.5 exactly; a unit test checks this.
  - Buffer bases now stay in the root table, so no register pair holds them for the whole kernel. A constant index uses `0 * 0 + c[base]`.
- **CSE after hoisting.** Work hoisted out of different `if` arms is merged afterwards: the same stride constant, offsets and masks.
- **Constants outermost.** `(r + k) + y` is lowered as `(r + y) + k`, so `w[base + 4 + i]` and `w[base + 5 + i]` share one address.
- **16-byte loads.**
  - `known_zeros` computes the low zero bits of every value, over all of its definitions, iterated to a fixed point.
  - Buffer bases are 16-byte aligned: `Root::set_buffer` now refuses other addresses with `Error::Align`. Vulkan's minStorageBufferOffsetAlignment is 16 for Satin.
  - Four LDG.E from one 16-byte-aligned address, under one predicate, in one block, with no store between, become one LDG.E.128 into four consecutive registers.
  - matvec's eight `x` loads are now two.
  - The simulator runs LDG.E.128 and asserts the address is aligned to the access size.
- **Differential tester** (`crates/sex-satin/tests/differential/`). Random shaders with loops, ifs, early returns, loads and stores, integer and float math, are run on the simulator and checked word for word against a reference interpreter. The gate runs 600 seeds; failures print the program, a shrunk version and Bobbin's listing.
- **Three miscompiles it found, fixed** (`lower.rs`). Each is kept as a shrunk regression test.
  - Allocation: a value written in a loop and read after it now lives through the loop's head. Before, the head's stepped counter could share its register.
  - Hoisting: predicated work is hoisted only when every read is later in the same iteration, under the same unchanged predicate. Before, a variable's only store under an `if` could run for every lane.
  - Copy propagation: a copy is not removed when its source is made again by a loop around both. Before, a read after the loop saw the final test's value.
  - 20,000 random seeds pass after the fixes. matvec costs one register more (48).

## Caveats

- These are static estimates (sum of stalls, a single-warp scoreboard walk), and H1 on the RTX 3070 still waits on GSP bring-up.
- At 48 registers an SM holds 40 warps of matvec. ptxas's 39 registers allow 48.

Next is V3.3 in the plan: register pressure, strength reduction, the reuse cache.
