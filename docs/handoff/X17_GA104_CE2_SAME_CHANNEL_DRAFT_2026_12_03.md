# GA104 CE2 same-channel reuse draft

The x17 v115 and v146 receipts prove two completed CE2 copies per GPU epoch,
but each pass used a fresh C56F channel. They do not prove a second GPFIFO
entry on one channel. The opt-in `diagnostic-ce2-same-channel` feature adds
that bounded experiment on the already working R535 C56F/C7B5 route.

The first packet still uses the existing VRAM round trip. The owner then
requires a clean GSP event queue, consumed USERD `GP_GET == GP_PUT == 1`,
both fences, exact copied bytes and unchanged guards. Only then does it
replace the source pattern, reset the destination and fence words, write a
second pushbuffer into the same mapped page, publish GPFIFO slot 1, and ring
the same owned doorbell. The second packet uses distinct nonzero fence values
and a different source seed. It must finish with `GP_GET == GP_PUT == 2`,
matching fence words, exact bytes and unchanged guards before the existing
STOP, idle check, RM FREE, and retained VAS/backing path.

Any timeout, data error, GSP event, uncertain notification, or readback error
stops the diagnostic. The BOOT DMA pool and VRAM registration remain reserved;
it does not retry on that GPU epoch. The feature excludes the CE2 IRQ source
experiment so the second packet cannot create an unaccounted interrupt.

Host gate: `cargo test -p sex-gpu-nv --lib` and
`cargo check -p sexgpu-nv --features diagnostic-ce2-same-channel --target x86_64-unknown-none`.
This draft has **no x17 hardware receipt**. The expected serial markers are
`[nvidia.copy.same_channel] phase=published` and `phase=verified` with the
same channel ID, distinct tokens, `GP_GET=GP_PUT=2`, and a clean subsequent
retirement. Hardware validation requires a fresh signed NVIDIA boot and the
usual zero-fault VT-d receipt after the Void R535 capture work is complete.

The second fence pair is the first pair for the current firmware epoch and
channel ordinal plus `0x100`. Host tests cover all three admitted epochs
and both ordinals without token reuse. The present feature is incompatible
with the IRQ source experiment; the ELF-swap epoch-1..3 path includes that
experiment, so this diagnostic currently runs only in its initial epoch.
