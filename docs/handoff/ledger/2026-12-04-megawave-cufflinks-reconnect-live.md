# Megawave port: cufflinks reconnects bonded devices (live path)

2026-12-04. From Gemini's `backup/megawave/integrated` (wave 4 `d90a395b3`,
wave 15 `dc4e87521`), servers phase. Builds on the module PR
(`2026-12-04-megawave-cufflinks-reconnect.md`). Needs an x17 proof.

One behaviour: cufflinks now pages bonded *classic* devices itself. Before,
a bonded classic device was only reconnected when it paged us. (Bonded LE
devices were already reconnected by `sex_bt::host` from their adverts, and that
is left alone.)
- At `Ready`, every classic bond is registered with
  `reconnect::ReconnectManager` and armed. LE bonds are not registered, and an
  LE entry that turns up later (from pairing) is removed when it comes due.
- One page at a time: the highest-priority due bond the scan has seen is
  paged with the existing `connect_audio`/`connect_hid` (audio first, then
  keyboard, then mouse). If it has not been seen, or is neither audio nor HID,
  that counts as a failed attempt.
- A page ends in `Connected`, in `ConnectFailed`, in a refused
  `CREATE_CONNECTION` (`Note::Refused`, which counts as a failure), or after
  15 s with no answer (`[cufflinks.reconnect.timeout]`, also a failure).
- Backoff is 1, 2, 4, 8, 15 and 30 s, then the device stays quiet until the
  next `Ready`. `Disconnected` re-arms it after 1 s; `Forget` removes it.
- Log lines: `[cufflinks.reconnect.wake] armed=N` and
  `[cufflinks.reconnect] addr=.. class=.. attempt=..`.

Review fixes (Codex on #1068): Gemini's version also started LE connections
from the cached scan list. `connect_le` holds `le_connecting` with no timeout
or cancel, so a bonded LE device that was gone blocked every other LE
connection. LE is now left to the host's advert-driven path. A refused page
left the device stuck in `Connecting`; refusals and the 15 s timeout now feed
the backoff.

Left out of Gemini's wiring: the `hid_multipoint` and `le_audio_lc3` calls
(modules not ported, see the module ledger). With them gone, the
AudioSuspended/VoiceClosed arms keep master's one-line form.

Tests: image build for `x86_64-sex.json` with `--cfg aes_force_soft` (no
warnings); `test_cufflinks_idle_gate.py`; reconnect module suite.

x17 check: boot with a bonded classic BT keyboard or headset and a bonded LE
mouse switched on. All should
connect without being touched (the LE one through the existing advert path) (`[cufflinks.reconnect]` lines, then
`[cufflinks.connected]`). Switch one off and on again: it should come back
within about 30 s. A bonded device left off should log at most 7 attempts and
then stop. Pairing a new device and Forget should work as before, and the idle
gate should still pass.
