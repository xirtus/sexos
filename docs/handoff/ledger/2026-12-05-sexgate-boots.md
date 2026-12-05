# sexgate runs on SexOS: SexOS file calls, `--share`, and a QEMU gate

Stage 2 (#1113) put the `sexgate` program in the image but it had never been booted.
Reading it against `sex-std` showed it could not have served a file on SexOS: its
file layer (`sexgate_core::files::StdFiles`) called `std::fs::canonicalize`,
`rename`, `hard_link`, `symlink_metadata` and `sync_all`, which std's Hermit backend
refuses, and it listed folders with `std::fs::read_dir`, which fails on an empty
folder there.

- `sexgate_core::files::Platform` names the few calls that differ between systems.
  `Platform::host()` is `std::fs`; `apps/sexgate` supplies SexOS's from
  `sex_std::fs` (rename, read_dir, canonical, fsync) and says there are no symlinks.
  `StdFiles::on(root, platform)` takes it; `StdFiles::new` keeps the host one.
- Part files are numbered across the whole process. Before, two connections
  uploading into one folder both used `.sexgate-part-1-<pid>` and the second failed.
- `sexgate --share FOLDER`: the folder caps are inside. Default `/`, sexgate's own
  folder, like every program. To serve one of the person's folders the run is
  granted it: `run +net sexgate --share @/home/photos`. `--dir` takes one too.
- `scripts/sexgate_gate.py` (CI: "Boot and runtime gates"): boots the image, fetches
  an `authorized_keys` with one key capped to `in`, starts sexgate from Spindle, and
  runs the real OpenSSH `sftp` through a forwarded port: upload, list, rename,
  mkdir, rmdir, download (bytes match), Spindle's `sum` of the file on the guest's
  disk matches, writes outside the cap fail, an unlisted key is refused.

Not yet: the gate uses classic key exchange (the runner's OpenSSH 9.6 has no ML-KEM);
per-session PKU domains; x17 proof.
