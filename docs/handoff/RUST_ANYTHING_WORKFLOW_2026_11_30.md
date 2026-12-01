# Rust Anything for SexOS

November 30, 2026

Use Rust Anything when a small NVIDIA routine has a runnable reference, or when a
host tool is already slated for a Rust port. It records how the reference
behaves and reports where the candidate differs. For NVIDIA, use it alongside
the [GSP host gate](../../scripts/nvidia_gsp_host_gate.sh) and x17 hardware
checks. For SexOS, keep it outside the sealed image build and required CI.

## Install and run

Run these commands from the root of a SexOS checkout.

```sh
scripts/rust-anything.sh --version
scripts/rust-anything.sh --help
```

The launcher downloads the upstream v5.1.0 release for macOS or glibc Linux on
arm64 or x86-64. It checks the release archive against the SHA-256 pinned in the
launcher and caches the executable under the checkout's ignored
`target/host-tools/rust-anything/` directory. Subsequent calls use the cached
binary. Use the launcher directly in a terminal or agent shell. The upstream
`setup` command is for machines that want global agent configuration changes.
[v5.1.0 release and checksums](https://github.com/erkamyaman/rust-anything/releases/tag/v5.1.0)

Generated v5.1.0 C bridge crates require Rust 1.97 or newer. Use an installed
host toolchain with `rustfmt` and `clippy`. The commands below use 1.98.1,
which passed the pilot on Apple Silicon. Set `RUSTUP_TOOLCHAIN` for those
commands so SexOS continues to use its own pinned toolchain.

## NVIDIA differential testing

Choose a deterministic encoder, parser or packet builder with a runnable
reference. Pin the upstream revision and include explicit input cases for the
protocol's boundaries. For example, a packet encoder can use vectors for
reserved bits, minimum and maximum field widths, and rejected values.

For a C leaf, prepare a scratch reference with a narrow C ABI. Set
`reference` to its absolute directory and `unit` to the ID shown by
`analyze`. The JSONL file can use records such as
`{"fn":"pack_word","args":[65535,255]}`.

```sh
port="$reference/rust/port"
scripts/rust-anything.sh analyze "$reference"
scripts/rust-anything.sh bridge "$reference" "$unit" --out "$port"
scripts/rust-anything.sh record "$port" --inputs "$reference/inputs.jsonl"
# Implement the bridge in "$port/src/port.rs" or call the existing Rust helper.
RUSTUP_TOOLCHAIN=1.98.1 scripts/rust-anything.sh build "$port"
scripts/rust-anything.sh diff "$port"
RUSTUP_TOOLCHAIN=1.98.1 scripts/rust-anything.sh gate "$port"
```

The C gate in v5.1.0 skips held-out fuzzing, so its behavior verdict covers the
recorded cases. Generated inputs can exceed the source parameter width and
narrow at the C ABI boundary. Supply typed boundary vectors explicitly and
inspect what got recorded. C++ and CUDA can be wrapped as runnable CLIs and
compared with whole-program replay. GSP timing, DMA, IOMMU state and physical
HDMI scanout require x17 evidence.
[v5.1.0 support matrix](https://github.com/erkamyaman/rust-anything/blob/v5.1.0/docs/STATUS.md#which-command-covers-which-language)

## SexOS host tool migrations

When replacing a Python or shell utility, start with a copy of one command and
its fixtures in a scratch directory. Record representative arguments, stdin,
and success and failure paths. Include `--fresh` for files or directories the
command changes so that replay can compare file effects. Recording executes
the reference program, so point it at disposable fixtures.

```sh
scripts/rust-anything.sh app record "$scratch" \
    --inputs "$scratch/inputs.jsonl" -- python3 reference.py
scripts/rust-anything.sh app replay "$scratch" --build ./rust-candidate
```

Add representative cases to the existing project tests when the port lands.
Include the reference revision, input vectors and the replay result with the
change so another contributor can reproduce a mismatch.
[Rust Anything workflow](https://github.com/erkamyaman/rust-anything/blob/v5.1.0/README.md#how-it-works)

## Pilot results

- The C adapter recorded a test bit-packer and matched all 78 cases after
  porting it. The full gate passed with held-out fuzzing skipped. Changing one
  shift by one bit produced 66 mismatches. Restoring the correct shift restored
  the 78 matches.
- Whole-program replay matched all 32 existing UVM vectors against the actual
  `copy_leaf` helper from SexOS commit `8fb68988a` on
  `codex/nvidia-leaf-differential`. A Python fixture reader applied the existing
  test's kind-bit normalization and expected rejection rules. A Rust CLI
  called the existing helper. This verified the replay workflow on real SexOS
  logic using the checked-in vectors from the branch's pinned UVM oracle.
  [NVIDIA R535 reference](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/535.113.01/kernel-open/nvidia-uvm/uvm_turing_mmu.c)

Keep the existing PTE oracle as the regression test. Try the launcher for the
next bounded helper that lacks a harness. If it makes cases easier to add and
mismatches easier to diagnose, use it for similar helpers.
