# x17 HDMI read-only follow-up, v196

Physical v194 established a powered sink on VBIOS HDMI path 3, connector 2,
HPD pin 27, and RM display ID `0x1000`. The HPD line was asserted and RM
reported the route connected. Two `GET_EDID_V2` replies were byte-identical.
The logged 384-byte reply includes a canonical 256-byte EDID (base block and
one CTA extension) followed by 128 zero padding bytes. Both canonical EDID
block checksums pass. The sink reports vendor `GSM`, product `0x0001`, and
name `LG TV SSCR2`. The 384-byte reply SHA-256 is
`ec254aa734bbe78f58a409c90e36a92b37c1853834eadae2383f4975af298508`;
the canonical 256-byte SHA-256 is
`5df052aeb7bacdcd1dfa44686a3fb4c03ab2d17dc7bd30469412a2031e5373e4`.
The raw EDID remains private because it can contain a monitor serial.
There is no corresponding powered-monitor Linux/Void EDID receipt to compare.

The v194 summary exceeded the serial logger's line limit before the selected
mode and DFP flags. This follow-up splits sink identity, mode, and DFP flags
into compact lines. Once stable EDID has been read, it also records read-only
SOR assembly and armed registers for each of four SORs, plus a PRIVRING
interrupt snapshot before/after the reads. Earlier invalid SOR owner masks
are not treated as evidence that the display engine has a usable scanout
route. The native GA102/Nouveau register interpretation is a diagnostic
reference, not a proven GSP-RM ownership rule. This image does not allocate
channels, program HDMI, submit graphics work, or publish a framebuffer.

Run `scripts/x17_hdmi_edid_receipt.py SERIAL` against a private x17 log to
verify contiguous 16-byte rows, the reply fingerprint, canonical length,
extension count, and block checksums. Default output reports hashes and
non-sensitive identity without printing raw bytes. The parser passed on the
v194 serial log, and rejected a deliberately missing row and a corrupted
checksum in temporary copies.

## Physical gate

1. Require signed v196 identity and a fresh GPU-ready epoch. Capture the
   original serial log, RM events, and VT-d fault counters.
2. Require path 3/connector 2/display `0x1000` connected, asserted HPD,
   `stable_reads=2`, `canonical_bytes=256`, and all EDID checksums zero.
3. Require complete `hdmi_mode` and `hdmi_dfp` lines. Record preferred and
   selected modes, TMDS limit, and HDMI capability/permission flags.
4. Compare `hdmi_sor_raw point=after_edid` with the earlier SOR inventory.
   If owner-mask decode remains invalid or RM has no active SOR/head route,
   stop before any scanout attempt. Preserve zero GPU/VT-d fault evidence.

The v194 raw evidence is
`/Users/xmacbookm5/Projects/Sex/sexwork/tether/logs/session-20261203-120928.log`.
The prior v194 image and receipt are under
`/tmp/sexos-handoff-20261130/x17-v194-hdmi-powered-inventory`.
