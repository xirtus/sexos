// SPDX-License-Identifier: GPL-3.0-only
// Native Wild searches safe section layouts before exposing a loadable ELF.
use sex_std as _;
mod wild_safe_elf;

fn main() {
    if let Err(error) = run() {
        libwild::error::report_error_and_exit(&error)
    }
}

fn run() -> libwild::error::Result {
    libwild::init_timing()?;
    let original: Vec<String> = std::env::args().collect();
    let informational = original.iter().any(|arg| matches!(arg.as_str(), "--version" | "--help" | "-h"));
    for seed in 0..=256 {
        let mut argv = original.clone();
        if seed != 0 {
            argv.push(format!("--shuffle-sections=.rodata*={seed}"));
            argv.push(format!("--shuffle-sections=.text*={seed}"));
        }
        let mut args = libwild::Args::new(|| argv.iter().cloned())?;
        args.parse(|| argv.iter().cloned(), &libwild::OsFileSystem)?;
        if seed == 0 {
            libwild::setup_tracing(&args)?;
        }
        let output = args.output_path().to_path_buf();
        if let Err(error) = libwild::run(args) {
            let _ = std::fs::remove_file(&output);
            return Err(error);
        }
        if informational {
            return Ok(());
        }
        match wild_safe_elf::first_refused(&output) {
            Ok(None) => {
                if seed != 0 {
                    eprintln!("wild: safe executable layout at seed={seed}");
                }
                return Ok(());
            }
            Ok(Some(address)) => {
                if seed == 0 || seed % 16 == 0 {
                    eprintln!("wild: refused executable bytes at {address:#x}; retrying (seed={seed})");
                }
            }
            Err(error) => {
                let _ = std::fs::remove_file(&output);
                return Err(error.into());
            }
        }
    }
    // Never leave the last refused ELF where Cargo or rustc could mistake it for success.
    let mut args = libwild::Args::new(|| original.iter().cloned())?;
    args.parse(|| original.iter().cloned(), &libwild::OsFileSystem)?;
    let _ = std::fs::remove_file(args.output_path());
    Err(std::io::Error::other("no safe executable layout among 256 shuffle seeds").into())
}
