// SPDX-License-Identifier: GPL-3.0-only
//! CLI entrypoint for `sexbuild`.
//!
//! Invoking `sexbuild` with no arguments runs the complete sealed image build
//! (replacing `scripts/entrypoint_build.sh`, `scripts/sexos_pipeline.sh`,
//! `scripts/sexos_build_trace.sh`, all Python checks/packers, `mtools`,
//! `xorriso`, and C `limine bios-install`).

#[cfg(target_os = "hermit")]
use sex_std as _;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sexbuild::checks::{check_architectural_truth, check_nonunix_target, check_tls_platform};
use sexbuild::driver::{run_entrypoint, run_trace};
use sexbuild::elf_keys::{run_key_bytes_cli, strip_recording_boot};
use sexbuild::fat::make_boot_image;
use sexbuild::firmware::{make_nvidia_firmware_pack, make_wifi_firmware_pack};
use sexbuild::iso9660::build_iso;
use sexbuild::limine_bios::{bios_install, patch_limine_paths, BiosInstallOptions};
use sexbuild::parity::verify_parity;
use sexbuild::pipeline_guard::run_pipeline_guard;
use sexbuild::receipts;
use sexbuild::std_overlay::prepare_sex_std_source;
use sexbuild::toml::parse_str as parse_toml;

fn print_usage() {
    eprintln!(
        "\
usage: sexbuild [command] [options]

  (no args) | build [--root DIR]
      Run the complete sealed SexOS image build (replaces scripts/entrypoint_build.sh).

  trace <spec.toml> [--root DIR]
      Run the sealed linear stage trace (requires SEXOS_TRACE_ACTIVE=1).

  verify-parity <shell_dir> <sexbuild_dir>
      Verify iso_root byte-for-byte, boot.img FAT tree+contents, and ISO9660+ElTorito+GPT.

  check-truth [--root DIR] [--run-host --evidence-dir DIR [--shard I/N]]
      Validate spec/*.sexspec obligations and optional host gates.

  check-nonunix-target [--root DIR]
      Validate x86_64-sex.json and compiler default cfg.

  check-tls-platform [--root DIR]
      Validate crates/sex-tls manifest pins, vendor hashes, and bare-metal Cargo graph.

  pipeline-guard [--root DIR]
      Run the pure-Rust ABI/PKRU/FSM source guard.

  key-bytes <elf-or-obj>...
      Scan ELF64 executable segments/sections for refused PKRU/XRSTOR bytes.

  receipt <begin|finish|collect> <spec.toml> [--out FILE] [--root DIR]
      Record, verify, or collect stage consumed_inputs receipts.

  std-source [out_dir] [--root DIR]
      Prepare the patched rust-src overlay for x86_64-sex-std.json.

  wifi-pack --out FILE [--firmware DIR] [--bt-firmware DIR]
  nvidia-pack --out FILE [--firmware DIR]
  boot-image --out FILE [--root ISO_ROOT]
  package-iso --root ISO_ROOT --out FILE
  limine-bios-install <device> [gpt_part_idx] [--quiet] [--force-mbr] [--uninstall] [--uninstall-data-file=FILE]
  patch-limine [paths...]
  strip-recording --root ISO_ROOT --receipt FILE"
    );
}

fn cwd_or_err() -> Result<PathBuf, String> {
    env::current_dir().map_err(|e| format!("cannot determine current directory: {e}"))
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    if args.is_empty() {
        let root = cwd_or_err()?;
        run_entrypoint(&root)?;
        return Ok(ExitCode::SUCCESS);
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(ExitCode::SUCCESS)
        }
        "build" => {
            let mut root = cwd_or_err()?;
            let mut i = 1usize;
            while i < args.len() {
                if args[i] == "--root" {
                    i += 1;
                    root = PathBuf::from(
                        args.get(i)
                            .ok_or_else(|| "--root requires a directory".to_string())?,
                    );
                } else {
                    return Err(format!(
                        "[FAIL] build takes no mode flags (unexpected: {})",
                        args[i]
                    ));
                }
                i += 1;
            }
            run_entrypoint(&root)?;
            Ok(ExitCode::SUCCESS)
        }
        "trace" => {
            let mut root = cwd_or_err()?;
            let mut spec: Option<PathBuf> = None;
            let mut i = 1usize;
            while i < args.len() {
                if args[i] == "--root" {
                    i += 1;
                    root = PathBuf::from(
                        args.get(i)
                            .ok_or_else(|| "--root requires a directory".to_string())?,
                    );
                } else if spec.is_none() {
                    spec = Some(PathBuf::from(&args[i]));
                } else {
                    return Err(format!("unexpected trace argument: {}", args[i]));
                }
                i += 1;
            }
            let spec_path = spec.ok_or_else(|| "usage: sexbuild trace <spec.toml>".to_string())?;
            let resolved = if spec_path.is_absolute() {
                spec_path
            } else {
                root.join(spec_path)
            };
            run_trace(&root, &resolved)?;
            Ok(ExitCode::SUCCESS)
        }
        "verify-parity" => {
            if args.len() != 3 {
                return Err("usage: sexbuild verify-parity <shell_dir> <sexbuild_dir>".to_string());
            }
            verify_parity(Path::new(&args[1]), Path::new(&args[2]))?;
            Ok(ExitCode::SUCCESS)
        }
        "check-truth" => {
            let mut root = cwd_or_err()?;
            let mut run_host = false;
            let mut evidence_dir: Option<PathBuf> = None;
            let mut shard = (0usize, 1usize);
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--root" => {
                        i += 1;
                        root = PathBuf::from(
                            args.get(i)
                                .ok_or_else(|| "--root requires path".to_string())?,
                        );
                    }
                    "--run-host" => run_host = true,
                    "--evidence-dir" => {
                        i += 1;
                        evidence_dir = Some(PathBuf::from(
                            args.get(i)
                                .ok_or_else(|| "--evidence-dir requires path".to_string())?,
                        ));
                    }
                    "--shard" => {
                        i += 1;
                        let raw = args
                            .get(i)
                            .ok_or_else(|| "--shard requires I/N".to_string())?;
                        let (a, b) = raw
                            .split_once('/')
                            .ok_or_else(|| "--shard must be I/N".to_string())?;
                        shard = (
                            a.parse().map_err(|_| "invalid shard index".to_string())?,
                            b.parse().map_err(|_| "invalid shard count".to_string())?,
                        );
                    }
                    other => return Err(format!("unknown check-truth option: {other}")),
                }
                i += 1;
            }
            check_architectural_truth(&root, run_host, evidence_dir.as_deref(), shard)?;
            Ok(ExitCode::SUCCESS)
        }
        "check-nonunix-target" => {
            let root = parse_single_root_opt(&args[1..])?;
            check_nonunix_target(&root)?;
            Ok(ExitCode::SUCCESS)
        }
        "check-tls-platform" => {
            let root = parse_single_root_opt(&args[1..])?;
            check_tls_platform(&root)?;
            Ok(ExitCode::SUCCESS)
        }
        "pipeline-guard" => {
            let root = parse_single_root_opt(&args[1..])?;
            run_pipeline_guard(&root, true)?;
            Ok(ExitCode::SUCCESS)
        }
        "key-bytes" => {
            if args.len() < 2 {
                return Err("usage: sexbuild key-bytes <file>...".to_string());
            }
            let clean = run_key_bytes_cli(&args[1..])?;
            Ok(if clean {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        "receipt" => {
            if args.len() < 3 {
                return Err(
                    "usage: sexbuild receipt <begin|finish|collect> <spec.toml> [--out FILE]"
                        .to_string(),
                );
            }
            let mode = args[1].as_str();
            let spec_path = PathBuf::from(&args[2]);
            let mut root = cwd_or_err()?;
            let mut out: Option<PathBuf> = None;
            let mut i = 3usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" => {
                        i += 1;
                        out = Some(PathBuf::from(
                            args.get(i)
                                .ok_or_else(|| "--out requires path".to_string())?,
                        ));
                    }
                    "--root" => {
                        i += 1;
                        root = PathBuf::from(
                            args.get(i)
                                .ok_or_else(|| "--root requires path".to_string())?,
                        );
                    }
                    other => return Err(format!("unknown receipt option: {other}")),
                }
                i += 1;
            }
            let spec = parse_toml(
                &fs::read_to_string(&spec_path)
                    .map_err(|e| format!("read {}: {e}", spec_path.display()))?,
            )?;
            match mode {
                "collect" => {
                    let res = receipts::collect(&root, &spec)?;
                    if let Some(out_path) = out {
                        fs::write(&out_path, res.to_pretty_string() + "\n")
                            .map_err(|e| e.to_string())?;
                    }
                }
                "begin" | "finish" => {
                    let stages = spec
                        .get("stage")
                        .and_then(|v| v.as_array())
                        .ok_or_else(|| "one stage required".to_string())?;
                    if stages.len() != 1 {
                        return Err("one stage required".to_string());
                    }
                    let tbl = stages[0]
                        .as_table()
                        .ok_or_else(|| "invalid stage table".to_string())?;
                    if mode == "begin" {
                        receipts::begin(&root, tbl)?;
                    } else {
                        receipts::finish(&root, tbl)?;
                    }
                }
                _ => return Err(format!("invalid receipt mode: {mode}")),
            }
            Ok(ExitCode::SUCCESS)
        }
        "std-source" => {
            let mut root = cwd_or_err()?;
            let mut custom_out: Option<PathBuf> = None;
            let mut i = 1usize;
            while i < args.len() {
                if args[i] == "--root" {
                    i += 1;
                    root = PathBuf::from(
                        args.get(i)
                            .ok_or_else(|| "--root requires path".to_string())?,
                    );
                } else if custom_out.is_none() {
                    custom_out = Some(PathBuf::from(&args[i]));
                } else {
                    return Err(format!("unexpected std-source arg: {}", args[i]));
                }
                i += 1;
            }
            let lib = prepare_sex_std_source(&root, custom_out.as_deref())?;
            println!("{}", lib.display());
            Ok(ExitCode::SUCCESS)
        }
        "wifi-pack" => {
            let root = cwd_or_err()?;
            let mut wifi = root.join("target/wifi-firmware");
            let mut bt = root.join("target/bt-firmware");
            let mut out: Option<PathBuf> = None;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--firmware" => {
                        i += 1;
                        wifi = PathBuf::from(args.get(i).ok_or("missing --firmware")?);
                    }
                    "--bt-firmware" => {
                        i += 1;
                        bt = PathBuf::from(args.get(i).ok_or("missing --bt-firmware")?);
                    }
                    "--out" => {
                        i += 1;
                        out = Some(PathBuf::from(args.get(i).ok_or("missing --out")?));
                    }
                    other => return Err(format!("unknown wifi-pack option: {other}")),
                }
                i += 1;
            }
            make_wifi_firmware_pack(&wifi, &bt, &out.ok_or("wifi-pack requires --out")?)?;
            Ok(ExitCode::SUCCESS)
        }
        "nvidia-pack" => {
            let root = cwd_or_err()?;
            let mut nv = root.join("target/nvidia-firmware");
            let mut out: Option<PathBuf> = None;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--firmware" => {
                        i += 1;
                        nv = PathBuf::from(args.get(i).ok_or("missing --firmware")?);
                    }
                    "--out" => {
                        i += 1;
                        out = Some(PathBuf::from(args.get(i).ok_or("missing --out")?));
                    }
                    other => return Err(format!("unknown nvidia-pack option: {other}")),
                }
                i += 1;
            }
            make_nvidia_firmware_pack(&nv, &out.ok_or("nvidia-pack requires --out")?)?;
            Ok(ExitCode::SUCCESS)
        }
        "boot-image" => {
            let cwd = cwd_or_err()?;
            let mut iso_root = cwd.join("iso_root");
            let mut out: Option<PathBuf> = None;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--root" => {
                        i += 1;
                        iso_root = PathBuf::from(args.get(i).ok_or("missing --root")?);
                    }
                    "--out" => {
                        i += 1;
                        out = Some(PathBuf::from(args.get(i).ok_or("missing --out")?));
                    }
                    other => return Err(format!("unknown boot-image option: {other}")),
                }
                i += 1;
            }
            make_boot_image(&iso_root, &out.ok_or("boot-image requires --out")?)?;
            Ok(ExitCode::SUCCESS)
        }
        "package-iso" => {
            let cwd = cwd_or_err()?;
            let mut iso_root = cwd.join("iso_root");
            let mut out: Option<PathBuf> = None;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--root" => {
                        i += 1;
                        iso_root = PathBuf::from(args.get(i).ok_or("missing --root")?);
                    }
                    "--out" => {
                        i += 1;
                        out = Some(PathBuf::from(args.get(i).ok_or("missing --out")?));
                    }
                    other => return Err(format!("unknown package-iso option: {other}")),
                }
                i += 1;
            }
            build_iso(&iso_root, &out.ok_or("package-iso requires --out")?)?;
            Ok(ExitCode::SUCCESS)
        }
        "limine-bios-install" => {
            let mut opts = BiosInstallOptions::default();
            let mut device: Option<PathBuf> = None;
            for arg in &args[1..] {
                if arg == "--quiet" {
                    opts.quiet = true;
                } else if arg == "--force-mbr" {
                    opts.force_mbr = true;
                } else if arg == "--uninstall" {
                    opts.uninstall = true;
                } else if let Some(f) = arg.strip_prefix("--uninstall-data-file=") {
                    if f.is_empty() {
                        return Err("Uninstall data file has a zero-length name!".to_string());
                    }
                    opts.uninstall_data_file = Some(PathBuf::from(f));
                } else if device.is_none() {
                    device = Some(PathBuf::from(arg));
                } else if opts.gpt_partition_index.is_none() {
                    opts.gpt_partition_index = Some(
                        arg.parse::<u32>()
                            .map_err(|_| format!("invalid GPT partition index: {arg}"))?,
                    );
                } else {
                    return Err(format!("unexpected limine-bios-install argument: {arg}"));
                }
            }
            let dev = device.ok_or("error: No device specified")?;
            bios_install(&dev, &opts)?;
            Ok(ExitCode::SUCCESS)
        }
        "patch-limine" => {
            let paths: Vec<PathBuf> = if args.len() > 1 {
                args[1..].iter().map(PathBuf::from).collect()
            } else {
                vec![PathBuf::from("limine")]
            };
            patch_limine_paths(&paths)?;
            Ok(ExitCode::SUCCESS)
        }
        "strip-recording" => {
            let mut iso_root: Option<PathBuf> = None;
            let mut receipt: Option<PathBuf> = None;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--root" => {
                        i += 1;
                        iso_root = Some(PathBuf::from(args.get(i).ok_or("missing --root")?));
                    }
                    "--receipt" => {
                        i += 1;
                        receipt = Some(PathBuf::from(args.get(i).ok_or("missing --receipt")?));
                    }
                    other => return Err(format!("unknown strip-recording option: {other}")),
                }
                i += 1;
            }
            strip_recording_boot(
                &iso_root.ok_or("strip-recording requires --root")?,
                &receipt.ok_or("strip-recording requires --receipt")?,
            )?;
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "[FAIL] entrypoint takes no mode flags (unknown command/flag: {other})"
        )),
    }
}

fn parse_single_root_opt(args: &[String]) -> Result<PathBuf, String> {
    let mut root = cwd_or_err()?;
    let mut i = 0usize;
    while i < args.len() {
        if args[i] == "--root" {
            i += 1;
            root = PathBuf::from(
                args.get(i)
                    .ok_or_else(|| "--root requires a directory".to_string())?,
            );
        } else {
            return Err(format!("unexpected argument: {}", args[i]));
        }
        i += 1;
    }
    Ok(root)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
