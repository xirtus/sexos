# 2026-11-29: The NVIDIA GSP pack lives on the EFI system partition, not in a slot

Follows `2026-11-28-nvidia-over-the-air.md` (#882). The OTA thread found the x17's system
slots may be 32 MiB (an early install), so #882's ~70 MB update image
(`sexos-update-boot.img`, boot.img + pack) would be refused with "no room", together with
everything else in that release. Today's boot.img fills about 32 MiB already.

- The update image is gone: `iso_root/boot.img` is again the only image (install and OTA),
  and its installed menu always has the "SexOS with NVIDIA GPU" entry, whose pack line is
  `MODULE_PATH=boot:///EFI/SEXOS/NVGSP.PAK`: `boot:///` is the ESP Limine started from.
  `sex_disk::install::compose` leaves `boot:///EFI/` lines alone (`ESP_PATH_PREFIX`).
- The pack is renamed `NVGSP.PAK` everywhere (ISO `firmware/NVGSP.PAK`,
  `sex_pdx::nvidia_gpu::FIRMWARE_MODULE`): `sex_disk::fat` writes 8.3 names only, and the
  kernel finds the module by that suffix. No kernel change.
- `sex_disk::fat::Fat::write_file_with(dev, path, size, fill)`: streamed write into one new
  contiguous run (38 MB never sits in Files' heap); `write_file` uses it.
- Files `UPDATE` path `espfw\0STOREPATH` (`updater::ESP_FIRMWARE`): copies a known pack
  (by header: `SEXNVFW*` with files) to `/EFI/SEXOS/NVGSP.PAK`. Log
  `[files.update.esp_firmware] dest= bytes= ok=`. ESP too full or fragmented -> "no free
  N MiB run".
- `boot once` refuses an entry whose `boot:///EFI/` files are missing on the ESP
  (`sex_disk::update::esp_files`), since Limine would stop there before Files could put
  the default back.
- Spindle: `firmware nvidia [PATH]` (default `/NVGSP.PAK`, after `fetch URL /NVGSP.PAK`).
- `tools/x17_release.py --nvidia`: serves `iso_root/firmware/NVGSP.PAK` too, then over the
  tether `fetch`, `firmware nvidia`, `boot once nvidia`, `restart`, and prints the receipt.

Tests: `sex-disk` 23 (new `esp_files_and_compose_keep_esp_paths`),
`scripts/tests/test_make_boot_image_nvidia.py`, `test_limine_nvidia_entry.py`.
