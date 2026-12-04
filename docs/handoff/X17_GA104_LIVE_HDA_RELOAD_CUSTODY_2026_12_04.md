# x17 GA104 live HDMI audio reload custody gate

The x17 has separately proved headless `sexgpu-nv` A → B → A copy-fenced ELF
replacement (v146), live HDMI image flips (v262), and Bell playback through
the LG (v293). These receipts do **not** establish replacement of a running
HDMI display plus audio route. The current kernel correctly denies FLR when
Bell holds the RTX HDA function `01:00.1`.

## What the code proves today

1. `servers/sexbell/src/sound.rs::close_ga104_route` stops the HDA stream,
   masks its IRQ, quiesces all standard HDA engines, and clears/readbacks PCI
   Bus Master. On failure it keeps `GA104_ROUTE` and its dedicated DMA pool
   pinned. `HDA_ROUTE_CLOSE_OP` returns `HDA_ROUTE_CLOSED` only on success.
2. That reply is from Bell, not a kernel transfer of PCI ownership. BOOT has
   given Bell the immutable `01:00.1` capability and separate DID/pool. The
   capability persists after the route closes. The kernel's
   `pci_command::nvidia_qualify_pre_flr` enumerates live PCI capabilities and
   classifies Bell's as `SiblingOwner::ForeignPd`. `gpu_flr_policy` rejects
   that owner before considering Bus Master or transaction-pending state. Its
   host test explicitly covers Bell PD 10 with Bus Master clear.
3. The current HDMI diagnostic parks in `hdmi_prepare::probe` after commit
   and calls `reject_unimplemented_requests`. No live display quiesce or
   reload IPC command is accepted there. The headless reload entry point is
   a separate opt-in diagnostic path.

Consequently, merely sending `HDA_ROUTE_CLOSE_OP` before the existing FLR
would leave the foreign owner and be denied. Treating Bell's reply as a
synthetic `QuiescedGpuPd` would be an incorrect authority transfer.

## Smallest safe kernel-enforced handoff

Add an explicit, opt-in Bell → kernel `freeze_display_hda_for_gpu_reset`
operation keyed to Bell's exact held `10de:228b` capability. The kernel must:

1. Validate the BDF/PCI identity, Bell's capability, dedicated HDA VT-d
   requester and pool, and a live GPU reset request. Require Bell's route to
   have closed successfully first; read PCI Bus Master = 0, D0, no pending
   transactions, stable BAR0 and a bounded HDA idle receipt. Do not infer
   this from a Bell boolean alone.
2. Create a generation-bound frozen sibling state only after those checks.
   While frozen, reject Bell's `device_command` Bus Master enable and any
   route reopen. Keep Bell's DMA backing mapped and quarantined across reset.
   The kernel may then admit the existing FLR preflight with an explicit
   `QuiescedForeignPd { owner, generation }` state. Do not rewrite it to
   `Unleased` or `QuiescedGpuPd`.
3. Complete the existing GSP unload, WPR2-zero, FLR, PCI BAR restore, VT-d
   reattachment and fresh GPU epoch gates. Thaw Bell only after the new GPU
   epoch is admitted, its HDA ELD is published and a new route opens. On any
   incomplete reset, leave the HDA freeze and both old DMA generations
   quarantined; a later survivor recovery must own the thaw decision.

The live GPU service also needs a bounded request handler to stop HDMI
updates, retire display channels after a notifier/idle barrier, invoke Bell
close/freeze, and only then enter `reload::unload`. Preserve the working
headless swap as a separate feature until that sequence is physically proven.

## Hardware acceptance sequence

1. On a fresh x17 GPU epoch with HDMI audio playing, request A → B → A
   through the new opt-in handler. Require Bell's close receipt, kernel
   frozen-sibling generation, HDA Bus Master off/transaction pending false,
   display channel idle, WPR2 HI zero, qualified FLR, VT-d reattach, and a
   fresh GSP-ready receipt. Keep old DMA pinned until reset completion.
2. Reopen Bell only after matching new ELD/epoch; verify moving HDMI desktop
   and a new PCM fence with audible LG output. Repeat while a video plays.
3. Inject a Bell shutdown failure and a reset timeout separately. Both must
   retain DMA and deny the new route/epoch; neither may fall back to a
   guessed PCI owner state.

This report identifies the missing authority protocol. It does not enable
FLR while Bell owns `01:00.1`, and it has no x17 deployment.

## First implemented code slice

An opt-in `diagnostic-gpu-hda-freeze` kernel feature now accepts Bell's exact
held `10de:228b` lease and dedicated DMA grant after Bell's successful
`close_ga104_route`. The kernel independently rereads the x17 paired PCI
identities, D0, Bus Master off, no pending PCIe transactions, Memory decode,
and BAR0 before recording a token bound to Bell's capability slot and the
current GPU firmware epoch. The token blocks Bell's PCI Bus Master enable
under the same lock that publishes it. The HDA DMA pool remains mapped.

Bell exposes explicit PD53-only `HDA_ROUTE_FREEZE_OP` and
`HDA_ROUTE_THAW_OP` calls. A thaw is denied until a **newer admitted GPU
epoch** exists, and it rereads quiet HDA PCI state. A failed or incomplete
reset therefore leaves the old generation frozen. Existing headless GPU
behavior does not call these operations.

Crucially, `nvidia_qualify_pre_flr` and `gpu_flr_policy` still classify the
held Bell capability as `ForeignPd` and deny FLR. The next code slice must
validate the freeze token in the FLR preflight and postflight, hold it through
all PCI writes and the fresh-epoch admission, and add live display channel
idle/retirement before requesting Bell's freeze. This opt-in slice is safe to
compile and inspect, but a freeze request on current hardware would not yet
complete a same-boot reload; leave it undeployed until that path is ready.

Host checks: `cargo check --locked -p sex-kernel --features
diagnostic-gpu-hda-freeze --target x86_64-unknown-none` and `cargo check
--locked -p sexbell --target x86_64-unknown-none` passed. The isolated freeze
state's two tests and existing FLR policy's five tests passed. No x17 test was
run.
