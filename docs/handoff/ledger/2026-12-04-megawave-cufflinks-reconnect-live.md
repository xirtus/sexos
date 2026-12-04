# Megawave port: cufflinks reconnects bonded devices (live path)

2026-12-04. From Gemini's `backup/megawave/integrated` (wave 4 `d90a395b3`,
wave 15 `dc4e87521`), servers phase. Builds on the module PR
(`2026-12-04-megawave-cufflinks-reconnect.md`). Needs an x17 proof.

One behaviour: cufflinks now starts connections to bonded devices itself.
Before, a bonded device was only reconnected when it paged us.
- At `Ready`, every bond (classic and LE) is registered with
  `reconnect::ReconnectManager` and armed.
- Each loop pass (controller ready, not stopping), the highest-priority due
  bond is connected if the scan has seen it: audio first, then keyboard, then
  mouse, using the existing `connect_audio`/`connect_hid`. If it has not been
  seen, or it is neither audio nor HID, that counts as a failed attempt.
- Backoff is 1, 2, 4, 8, 15 and 30 s, then the device stays quiet until the
  next `Ready`. `Connected` clears it; `ConnectFailed` advances it;
  `Disconnected` re-arms it after 1 s; `Forget` removes it. Pairing and
  HID/audio setup register the device with its class.
- Log lines: `[cufflinks.reconnect.wake] armed=N` and
  `[cufflinks.reconnect] addr=.. class=.. attempt=..`.

Left out of Gemini's wiring: the `hid_multipoint` and `le_audio_lc3` calls
(modules not ported, see the module ledger). With them gone, the
AudioSuspended/VoiceClosed arms keep master's one-line form.

Tests: image build for `x86_64-sex.json` with `--cfg aes_force_soft` (no
warnings); `test_cufflinks_idle_gate.py`; reconnect module suite.

x17 check: boot with a bonded BT keyboard and headset switched on. Both should
connect without being touched (`[cufflinks.reconnect]` lines, then
`[cufflinks.connected]`). Switch one off and on again: it should come back
within about 30 s. A bonded device left off should log at most 7 attempts and
then stop. Pairing a new device and Forget should work as before, and the idle
gate should still pass.
