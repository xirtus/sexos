# Native SexOS compute client

This `no_std` Rust library models one GA104/SM86 device, one owner task
and a bounded resource context with one pinned Mesa add-one launch. It
uses the repository's resource v2 codec for context creation, allocation,
binding, copies, unbinding, free, and close. The
[submit v2 codec](../../crates/sex-pdx/NVK_SUBMIT_V2.md) carries the
same exact resource context, object and completion point. The client
exports SexOS Rust types and calls. It has no NVIDIA CUDA loader, CUDA C
symbols, or generic kernel entry point.

## One launch

1. Discover a backend that reports a qualified GA104, a nonzero service
   epoch, resource v2, and an add-one submit path using that resource
   context. Open a context for the same epoch.
2. Allocate one 4 KiB local buffer and bind it at `VA_START`
   (`0x01e00000`). Upload a page with the little-endian seed at byte
   zero, a sentinel at byte four, and guard `0x513ba710` at byte eight.
   The sentinel is `0xdecafbad` unless that equals `seed.wrapping_add(1)`,
   in which case use its bitwise complement. The rest of the page is zero.
3. Launch `launch_add_one(buffer)` and retain the returned point.
   Its reply acknowledges publication only; the buffer remains pinned.
   `synchronize(fence, poll_limit)` checks status at most that many
   times. If the polling budget expires, keep the context and retry
   polling the same point. The client rejects memory operations until
   verified completion.
4. Download the full page and compare it to the upload with only byte
   offsets 4–7 replaced by `seed.wrapping_add(1)`. Unbind, free, and
   close after all allocations are retired. An uncertain operation or
   malformed reply poisons the context. Drop does not release backing.

General allocations in this subset follow the v2 limits of six live
objects, 128 KiB per object, and 248 KiB total. Transfer offsets are
checked against the complete object. The first 168 bytes of the 4 KiB
staging page belong to Submit; copies use the remaining 3928 bytes per
request with object offsets advanced separately. A failed multi-chunk copy
can leave earlier chunks transferred. This context accepts one launch only;
another launch needs a fresh context with a unique ID in the service epoch.
The pinned shader itself always uses the one local page at `VA_START`.

## Service prerequisites

- **Discovery and transport.** An adapter needs authenticated PD53
  discovery tied to the active device and service epoch. It must
  serialize one outstanding request per caller domain, match replies,
  and quarantine the owner lane after an uncertain reply until the
  service provides a way to resolve it. This includes uncertain open
  replies, before a context handle exists.
- **Resources and staging.** PD53 needs real bounded per-owner allocators
  and an authorized 4 KiB staging grant. Upload and download acknowledge
  only after the requested bytes are transferred with verified visibility.
  V2 resource transactions and the consuming C56F/C7C0 channel must share
  the same retained VAS. In particular, the service must bind the exact
  live local object selected by submit into slot 15 with read/write access.
- **Submission and retirement.** PD53 still needs to receive submit v2,
  capture its fixed staging record and run the codec under the active
  context's ownership lock. The service must pin the exact object and
  staged command bytes through launch, validate the initial page, and
  distinguish enqueue acceptance from verified queue consumption, GR
  idle and a guarded full-page result. It must preserve
  late replies on inbox pressure, report a lost epoch as device loss, and
  keep uncertain mappings pinned until verified retirement or reset. The
  standalone v1 fixture context and private resource path are insufficient.
- **Physical acceptance.** On a qualified GA104, repeat with distinct
  uploaded seeds and require exact results, unchanged guards, a quiet
  fault window and verified teardown. The fake backend computes a CPU
  reference result and provides no hardware evidence. The subsequent
  CUDA Driver API workload needs a separate pinned cubin, validated
  parameter layout, and the remaining SDK/API work.

## Verification

```sh
cargo test --locked --offline --manifest-path ports/sexos-compute/Cargo.toml
cargo check --locked --offline --manifest-path ports/sexos-compute/Cargo.toml --target x86_64-unknown-none
```

The fake service runs the canonical resource and submit v2 validators.
Non-x86 hosts compile those architecture-neutral codecs directly from
their repository sources. The SexOS target uses the exports from sex-pdx.
