# Radeon HDMI/DP audio in Bell (AMD test machine, ASUS TUF A14)

Stage S5 groundwork for the ASUS TUF A14 (Strix Halo), written before the laptop arrives.
On that machine the only HD Audio controller is the Radeon's HDMI/DP audio function
(`1002:1640`, 64:00.1); speakers, jack and microphones sit behind the Audio Coprocessor
(ACP 7.0, `1022:15e2` rev 0x70) and SoundWire, which come later.

- BOOT leases Radeon display audio to Bell. Monitor-only HD Audio functions are now
  leased after every other device, so a chipset controller with analog sound always
  holds the sound slot (20) and a Radeon one takes it only when it is the only one.
  NVIDIA's display audio stays unleased (the x17 is unchanged).
- For AMD HD Audio (vendor 1002 and 1022) BOOT clears PCIe Enable No Snoop, and Bell
  flushes ring memory by hand (`Hda::sync`, CLFLUSH) so a controller that skips the
  CPU caches still plays what Bell wrote and Bell reads what it recorded.
- AMD display codecs (`1002:aaxx`) take no DIP verbs: the GPU's display engine builds
  the audio InfoFrame and hands the codec the monitor's ELD. Bell routes the stream.
- Still needed for sound on a monitor: the display side (DCN audio endpoint enable,
  ELD, audio packets on the DIG) in the AMD display driver.

Gates: `scripts/sound_host_gate.sh` (tests/bell_hdmi.rs), `fuzz/drivers` `drv_hda`
(a quarter of inputs run as an AMD controller).
