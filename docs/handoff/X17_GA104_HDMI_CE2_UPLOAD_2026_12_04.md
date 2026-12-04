# GA104 HDMI desktop upload through CE2

The opt-in PD53 feature `diagnostic-hdmi-desktop-ce2` keeps the v267 A/B display qualification and CRC shutdown. It uses the existing PD1 feature `diagnostic-nvidia-desktop-snapshot` and BOOT CPU grants. The CE2/HDMI path passed x17 hardware validation in signed v268 and v269.

After the B receipt, the driver creates one private C56F/C7B5 channel on CE2, runlist 1, CHID 0. The source uses the v124 Nouveau doorbell value 0x10000. The first two BOOT DMA pages remain the display pushbuffers. The rest supplies a 245,760-byte coherent source strip, private FIFO, pushbuffer, semaphores, RM fault method buffer, instance, USERD and coherent translation tables. Only the two previously verified linear image ranges are mapped as writable local-video upload targets. The driver checks each transfer against the retired back image and the visible 1920×1080 bounds. See the [v124 CE2 hardware receipt](X17_GA104_V124_CE2_MSI_LONG_HARDWARE_2026_12_02.md).

Each frame transfers 33 strips of 32 rows and one strip of 24 rows. Every submission checks the distinct copy and terminal fence payloads and waits for GP_GET to reach its GP_PUT. The next strip may then reuse coherent source and command storage. Unexpected FIFO state, timeout, VT-d change, or display fault parks PD53 with all mappings and both images retained. The first CE2 frame additionally reads back every visible byte through PRAMIN before publishing the image.

## Hardware acceptance

1. Confirm the v267 A/B changed output CRC, followed by `phase=desktop_crc_stop` with a finished, overflow-free context.
2. Require `phase=desktop_ce2_ready chid=0 runlist=1 chunk_bytes=245760`.
3. Request 3 must print `bytes=8294400 chunks=34 fence=68 full_readback=true` before `phase=desktop_flip request=3` at PUT 87. Request 4 must report fence 136, full_readback=false and PUT 112. Confirm matching pictures and cursor motion physically.
4. Compare `upload_ticks` and `first_strip_to_ready_ticks` across changed frames starting at request 4. The first measurement includes full destination readback. A CE GPFIFO wrap occurs on transfer 512, during request 18.
5. On a fault, preserve the error and last complete frame receipt. Return to the v267 build for the PRAMIN path. A live failed submission keeps its DMA resources pinned.

PD1 still snapshots, hashes and hands off the whole frame one strip at a time, including for a cursor-only change. PD53 converts every pixel and fences 34 sequential copies. The upload timing covers conversion and CE completion. First-strip-to-ready timing includes producer waits between strips and hashing. Neither measures time from user input to physical scanout. For damage-based uploads, each inactive image needs a record of which frame and cursor it already contains so both old cursor footprints and intervening desktop changes can be repaired.

## Frame publication latency

On v268, x17 reported 0–2 ticks of CE2 upload time after the first, fully
read-back transfer. The same frames took 321–422 ticks from first strip to
ready. The producer published one of 34 strips per Display loop and the
consumer waited up to 10 ticks between observations. Display can sleep
8 ticks per idle iteration. The per-strip waits dominated this sample.

The full-frame handoff replaces both the private producer frame and the
256 KiB strip grant with one immutable 1080p snapshot. Update the kernel,
PD1 and PD53 together. The kernel maps it CPU-only, with write access in
PD1 and read access in PD53. The reverse acknowledgement page prevents
overwrites while PD53 stages the frame. PD53 acknowledges only after all
34 bounded uploads succeed. An unsuccessful transfer keeps its frame
pinned. The display channel still waits for a fresh begun notifier before
retiring the previous front. A/B qualification retains independent FNV
verification in PD53. PD1 computes the hash once per candidate and
suppresses identical images.

For an x17 comparison, record a motion-heavy 1080p60 interval covering
request 18 and at least two 60-frame sample points. On
`phase=desktop_ce2_upload`, compare `request_to_capture_ticks`,
`capture_ticks`, `ready_wait_ticks` and `upload_ticks`. On
`phase=desktop_flip`, compare `capture_to_begun_ticks` and
`ready_to_begun_ticks`. Derive observed flips per second from
`1000 * sample_frames / sample_ticks` during continuous motion. Capture
begins when PD1 samples the committed primary front. The begun notifier
does not measure input delivery or the LG panel's physical response.

## x17 results

Signed v268 (`sha256:3edfb20cdba5f80814d22348f67f55709ed9589ef8c5f255846c8f98a1d8df16`) was accepted in slot B. CE2 CHID 0 on runlist 1 passed request 3's full 8,294,400-byte readback, then kept flipping beyond the first GPFIFO wrap at request 18. Later `first_strip_to_ready_ticks` was typically 321–342, while `upload_ticks` was 0–2. No stopped reason was observed. The user saw HDMI playback improve, though it still lagged.

Signed v269 (`sha256:001def99d8023477c938adfc63bd5cefd0d63ed46d7a0a0b24b7e7cb8dbd99a6`) was accepted in slot A and rebuilt the kernel, PD1 and PD53 together. It passed first-frame readback and continued through hundreds of completed flips and CE wraps without a stopped reason. Request 120 reported `capture_to_begun_ticks=25` and request 180 reported 32; request 240 reported 44. The last 60-frame samples were 2,350, 2,200 and 2,033 ticks, corresponding to 25.5, 27.3 and 29.5 flips/s during changing desktop content. Request 120's capture and 34 CE2 uploads took 8 and 10 ticks respectively. The user reported playback on the LG was now near instant. Raw v268 and v269 boot and hardware logs, with SHA-256 manifests, are archived in the private `sexosdotfiles` repository under `sexos/evidence/x17-ga104/2026-12-04-v268-hdmi-ce2` and `2026-12-04-v269-hdmi-frame` (commit `5083c89`). The signed images remain local at `/tmp/sexos-handoff-20261130/` for immediate rollback testing.

Signed v270 (`sha256:8e47604a5270008ce710e38ef736479759476a2bcbc3299159f8f854bcfe9fc2`) was accepted in slot B. It compares canonical outgoing pixels with the acknowledged CPU snapshot while copying; the A/B qualification still hashes independently. Request 4 reported `capture_ticks=1`, `capture_to_begun_ticks=15`, `sink_check_ticks=1`, and `flip_wait_ticks=8`. In the later hardware report, request 360 reported capture 1, CE2 upload 10, capture-to-begun 21, sink check 4, and flip wait 6 ticks. No stopped reason was observed. Raw evidence is in private `sexosdotfiles` commit `83ec215`. The paired receipts show capture improved, while 1080p/60 output still has a separate flip and presentation cadence to optimize.

## Steady-state capture cost

v269's samples showed 8–10 ticks to capture, 10–11 to stage and 7–23 from
ready to the begun receipt. The steady-state path compares and copies the
opaque ARGB image in one pass. It compares against the last acknowledged
mailbox image and includes the clipped cursor sprite. Alpha-only changes
and changes entirely covered by an unchanged cursor leave the request
pending. The first two images retain their independently verified FNV
receipts. The runtime flip receipt uses request and generation to identify
frames.

In a local optimized ARM64 host benchmark of 101 full-HD captures, a
copy plus FNV took 8,044 µs median, compared with 170 µs for the exact
comparison and cursor composite. The x17 measurement is
`capture_ticks` on request 4 and later. `sink_check_ticks` isolates
the existing stable EDID check, and `flip_wait_ticks` measures the
interval from that check to the completed begun receipt. Both checks
still run on each flip. The CE2 upload and A/B retirement are unchanged.
