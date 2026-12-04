# x17 v302: fresh golden GR context promoted

Signed v302 (`864c46c676e3852772d3229e53aa52d134b935804160082e4e305edce472977c`)
was accepted in slot A and run once through the NVIDIA entry. It repeated
the fresh R535 root/device/subdevice, VAS, reserved-PDE control, and C56F
allocation from v301 in a new GPU epoch. The new step sent the complete
560-byte `GPU_PROMOTE_CTX` request (`0x2080012b`) for the nine-entry golden
context. R535 accepted it: the hardware receipt logged
`phase=golden_promoted client=0xc1d00002 channel=0xf1f00000 entries=9`.
The subsequent C797 object allocation succeeded under that channel and the
terminal receipt was `context=promoted c797=initialized backing=retained
submission=none`.

The server's post-promotion and post-C797 guards checked RTX VT-d and GSP
events before parking. It did not BIND or SCHEDULE the channel, publish a
GPFIFO entry, ring a doorbell, or execute a draw. A successful RM promotion
also does not independently prove the GPU can walk the installed PDB.

This clears the earlier status-31 golden-promotion blocker seen on the old
VAS path. The next bounded hardware gate is a fresh child/context and a
shader-free fence submission: first prove BIND/SCHEDULE and token, then
`GP_GET` advancement and an exact private fence. Keep every backing and
mapping pinned through verified completion or reset. A draw and Vulkan
enumeration remain separate later gates.

Raw x17 log, manifest and image hash are in private `sexosdotfiles`
`7c73cda`, `sexos/evidence/x17-ga104/2026-12-04-v302-gr-golden-promotion/`.
