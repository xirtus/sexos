# 2026-11-28: The NVIDIA GPU driver reaches installed systems over the air

Until now `sexgpu-nv` (GSP-RM boot, N4b/N4c) could only start from the ISO's
"SexOS with NVIDIA GPU" entry: its 38 MB firmware pack was kept out of `boot.img`, which
Limine loads into RAM on every ISO entry (and the kernel takes at most 64 MiB of). The
x17 now boots an installed slot and updates over the Wi-Fi tether, so the driver had never
run on it: ~110 tether boots all show the RTX 3070 parked in D3cold.

- `scripts/make_boot_image.py --with-nvidia`: the **update image** `sexos-update-boot.img`
  = `boot.img`'s files plus `firmware/nvidia-gsp.pack`, with the NVIDIA entry kept (last,
  never the default). Only when the pack holds files; an offline build gets a note and no
  entry. `iso_root/boot.img` (ISO RAM copy, installer) is unchanged.
- `scripts/sexos_build_trace.sh` builds it beside the ISO (not inside it);
  `scripts/ci_image_pack.sh` puts it in the `sexos-image` artifact.
- `tools/x17_release.py` ships the update image (falls back to `iso_root/boot.img` for
  older runs); `--nvidia` then runs `boot once nvidia`, `restart`, and prints every
  `[nvidia.*]`/`[sexgpu-nv.*]` line of that start.
- One-time boot entry: `sex_disk::update::State.once` (`once=N` in the `# sexos-state`
  line, written only while set; old parsers ignore it). `default_entry()` prefers it;
  `on_start` (Files' start) clears it, so a hang falls back after one power cycle.
  Refused while an update is on trial. `entry_number(menu, title)` counts top-level
  entries like `DEFAULT_ENTRY`.
- Files: `UPDATE` with path `once\0TITLE` (`updater::ONCE`) rewrites the menu; log
  `[files.update.once] slot= entry= title= ok=`.
- Spindle: `boot once ENTRY|nvidia` (works over the tether), then `restart`.

Tests: `sex-disk` `boot_once_starts_an_entry_one_time`, `scripts/tests/test_make_boot_image_nvidia.py`
(update image keeps the entry + pack, pack only when it has files). No ABI change (reuses
`UPDATE` 22), no kernel change.
