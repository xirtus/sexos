# GA104 HDMI desktop upload through CE2

The opt-in PD53 feature `diagnostic-hdmi-desktop-ce2` keeps the v267 A/B display qualification and CRC shutdown. It uses the existing PD1 feature `diagnostic-nvidia-desktop-snapshot` and BOOT strip grants. Software validation covers the driver and packet shape. The combined CE2 and HDMI path awaits x17 validation.

After the B receipt, the driver creates one private C56F/C7B5 channel on CE2, runlist 1, CHID 0. The source uses the v124 Nouveau doorbell value 0x10000. The first two BOOT DMA pages remain the display pushbuffers. The rest supplies a 245,760-byte coherent source strip, private FIFO, pushbuffer, semaphores, RM fault method buffer, instance, USERD and coherent translation tables. Only the two previously verified linear image ranges are mapped as writable local-video upload targets. The driver checks each transfer against the retired back image and the visible 1920×1080 bounds. See the [v124 CE2 hardware receipt](X17_GA104_V124_CE2_MSI_LONG_HARDWARE_2026_12_02.md).

Each frame transfers 33 strips of 32 rows and one strip of 24 rows. Every submission checks the distinct copy and terminal fence payloads and waits for GP_GET to reach its GP_PUT. The next strip may then reuse coherent source and command storage. Unexpected FIFO state, timeout, VT-d change, or display fault parks PD53 with all mappings and both images retained. The first CE2 frame additionally reads back every visible byte through PRAMIN before publishing the image.

## Hardware acceptance

1. Confirm the v267 A/B changed output CRC, followed by `phase=desktop_crc_stop` with a finished, overflow-free context.
2. Require `phase=desktop_ce2_ready chid=0 runlist=1 chunk_bytes=245760`.
3. Request 3 must print `bytes=8294400 chunks=34 fence=68 full_readback=true` before `phase=desktop_flip request=3` at PUT 87. Request 4 must report fence 136, full_readback=false and PUT 112. Confirm matching pictures and cursor motion physically.
4. Compare `upload_ticks` and `first_strip_to_ready_ticks` across changed frames starting at request 4. The first measurement includes full destination readback. A CE GPFIFO wrap occurs on transfer 512, during request 18.
5. On a fault, preserve the error and last complete frame receipt. Return to the v267 build for the PRAMIN path. A live failed submission keeps its DMA resources pinned.

PD1 still snapshots, hashes and hands off the whole frame one strip at a time, including for a cursor-only change. PD53 converts every pixel and fences 34 sequential copies. The upload timing covers conversion and CE completion. First-strip-to-ready timing includes producer waits between strips and hashing. Neither measures time from user input to physical scanout. For damage-based uploads, each inactive image needs a record of which frame and cursor it already contains so both old cursor footprints and intervening desktop changes can be repaired.
