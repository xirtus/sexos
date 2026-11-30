// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust firmware pack builders (`scripts/make_wifi_firmware_pack.py` and
//! `scripts/make_nvidia_firmware_pack.py`) with pinned SHA-256 verification.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::deflate::deflate_raw;
use crate::sha256::{sha256_bytes, sha256_hex};

const WIFI_MAGIC: &[u8; 8] = b"SEXWIFW2";
const NV_MAGIC: &[u8; 8] = b"SEXNVFW1";
const ENTRY_BYTES: usize = 88;
const NAME_BYTES: usize = 44;
const PAGE: usize = 4096;
const COMPRESS_FROM: usize = 64 * 1024;
const WIFI_MAX_FILES: usize = 64;

const WIFI_PINS: &[(&str, &str)] = &[
    (
        "iwlwifi-Qu-b0-hr-b0-77.ucode",
        "5e53c77a19f0cfabe039541bad814f90f47a6fec75ca6e3274610167c25897de",
    ),
    (
        "iwlwifi-Qu-c0-hr-b0-77.ucode",
        "71bfd1f64299dcc32a6b3ff068a3b7c189f56a78d9d90add4b79cd463506700e",
    ),
    (
        "iwlwifi-QuZ-a0-hr-b0-77.ucode",
        "8f1b9bb98739a402d8414b7855b2c42256550ede329d06947d0f431f538dde77",
    ),
    (
        "iwlwifi-QuZ-a0-jf-b0-77.ucode",
        "6b9013d1c9987042ad6a62e28a8e142c8a1f0348d783176a290be549d8902262",
    ),
    (
        "iwlwifi-cc-a0-77.ucode",
        "19db22bb74427b2be3490ea3dcd19f1a4f1821233c9bfdec822be5a10cf8d335",
    ),
    (
        "iwlwifi-ma-b0-gf-a0-89.ucode",
        "fd745741f4b9d722cfdc313747f04b4375c1e30370b97de59e2e9712e151822e",
    ),
    (
        "iwlwifi-ma-b0-gf-a0.pnvm",
        "9d540dde17b8fce6bc08d39ac7745bafa724b6d49825c745aeb5650223424d98",
    ),
    (
        "iwlwifi-so-a0-gf-a0-77.ucode",
        "87590ea9535a8939fddb296bc7622f3a900f28f47b45cb4e435a2a1d5f496ccd",
    ),
    (
        "iwlwifi-so-a0-gf-a0.pnvm",
        "1597d11ad821a8e0c313c8bcac6201522407b10f60c78740bc057fac7f148d62",
    ),
    (
        "iwlwifi-so-a0-gf4-a0-77.ucode",
        "d945bce539ee78033a85c288da9b988b2651a1623c5f6081b7db510d3967df76",
    ),
    (
        "iwlwifi-so-a0-gf4-a0.pnvm",
        "e55640e849b16a387895807c18fa3c73f6750aa4721eb7a1070739a316e5e20e",
    ),
    (
        "iwlwifi-ty-a0-gf-a0-77.ucode",
        "fd8977dbfacfe50b8a6601479aa9ffd21d01e274e4a9efd13935dd9d667fd45b",
    ),
    (
        "iwlwifi-ty-a0-gf-a0.pnvm",
        "9ec7f36114c68d518f6c34212c3e7959ff60be0d1fae8e774a70cf6d9b7159fd",
    ),
];

const BT_PINS: &[(&str, &str)] = &[
    (
        "ibt-19-0-4.sfi",
        "2e6a2027b9eeb3aa94255f10752bb828077739104b8be6769c7500322edddfd6",
    ),
    (
        "ibt-19-0-4.ddc",
        "fe272982577efdc289cfe3e8bedafca607c0b7d6c9df1aab1880e22ef930d077",
    ),
    (
        "ibt-0041-0041.sfi",
        "2e5f11ecc302e10dba51e9e07babef1b6d5c2a2359c695f1a23836552271d906",
    ),
    (
        "ibt-0041-0041.ddc",
        "fe272982577efdc289cfe3e8bedafca607c0b7d6c9df1aab1880e22ef930d077",
    ),
    (
        "ibt-0040-0041.sfi",
        "f14d059858623283f9e1bca3c9f5c5edc272cf538959d8f194327e3a9af5a75a",
    ),
    (
        "ibt-0040-0041.ddc",
        "fe272982577efdc289cfe3e8bedafca607c0b7d6c9df1aab1880e22ef930d077",
    ),
];

const NV_FILES: &[&str] = &[
    "booter_load-535.113.01.bin",
    "booter_unload-535.113.01.bin",
    "bootloader-535.113.01.bin",
    "gsp-535.113.01.bin",
    "LICENCE.nvidia",
];

const NV_PINS: &[(&str, &str)] = &[
    (
        "booter_load-535.113.01.bin",
        "3ab46bf4c70d72e8fc89d98e6bdc9b83a61954a586629d26b8b5653a620237e0",
    ),
    (
        "booter_unload-535.113.01.bin",
        "09240c83595856a0fe70d2ab3ec7325455cd8adfc48ec7b47f6fced1e5431beb",
    ),
    (
        "bootloader-535.113.01.bin",
        "076d2a0675131ad8a8de215c611ce4271289adcc03e2cf39995f9b29079e2136",
    ),
    (
        "gsp-535.113.01.bin",
        "e30231ec0d317021770e16c81ae2c0553f728d0344248827582f78132c9447d4",
    ),
];

pub fn collect_wifi_bt_files(wifi_dir: &Path, bt_dir: &Path) -> Vec<PathBuf> {
    let mut by_name: BTreeMap<String, PathBuf> = BTreeMap::new();
    if wifi_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(wifi_dir) {
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if p.is_file()
                    && !name.ends_with(".part")
                    && (name.starts_with("iwlwifi-") || name.starts_with("ibt-"))
                {
                    by_name.insert(name, p);
                }
            }
        }
    }
    if bt_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(bt_dir) {
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if p.is_file() && !name.ends_with(".part") && name.starts_with("ibt-") {
                    by_name.insert(name, p);
                }
            }
        }
    }
    by_name.into_values().collect()
}

pub fn build_wifi_pack_bytes(files: &[PathBuf]) -> Result<Vec<u8>, String> {
    let mut sorted = files.to_vec();
    sorted.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    if sorted.len() > WIFI_MAX_FILES {
        return Err(format!(
            "too many firmware files: {} > {}",
            sorted.len(),
            WIFI_MAX_FILES
        ));
    }

    let mut header = Vec::new();
    header.extend_from_slice(WIFI_MAGIC);
    header.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());

    let start = (header.len() + ENTRY_BYTES * sorted.len()).div_ceil(PAGE) * PAGE;
    let mut data = Vec::new();

    for f in &sorted {
        let fname = f.file_name().unwrap().to_string_lossy();
        let name_bytes = fname.as_bytes();
        if name_bytes.len() >= NAME_BYTES {
            return Err(format!("firmware name too long: {fname}"));
        }
        let raw = fs::read(f).map_err(|e| format!("read {}: {e}", f.display()))?;
        let (body, inflated) = if raw.len() >= COMPRESS_FROM && fname.starts_with("iwlwifi-") {
            let packed = deflate_raw(&raw);
            if packed.len() < raw.len() {
                (packed, raw.len() as u32)
            } else {
                (raw.clone(), 0u32)
            }
        } else {
            // Cufflinks (`sex_bt::pack::find`) reads `ibt-*` stored uncompressed!
            (raw.clone(), 0u32)
        };

        let offset = (start + data.len()) as u32;
        let mut padded_name = [0u8; NAME_BYTES];
        padded_name[..name_bytes.len()].copy_from_slice(name_bytes);
        header.extend_from_slice(&padded_name);
        header.extend_from_slice(&inflated.to_le_bytes());
        header.extend_from_slice(&offset.to_le_bytes());
        header.extend_from_slice(&(body.len() as u32).to_le_bytes());
        header.extend_from_slice(&sha256_bytes(&raw));

        data.extend_from_slice(&body);
        let pad = (PAGE - (data.len() % PAGE)) % PAGE;
        data.resize(data.len() + pad, 0);
    }

    header.resize(start, 0);
    header.extend_from_slice(&data);
    Ok(header)
}

pub fn make_wifi_firmware_pack(
    wifi_dir: &Path,
    bt_dir: &Path,
    out_path: &Path,
) -> Result<(), String> {
    let files = collect_wifi_bt_bytes_checked(wifi_dir, bt_dir, false)?;
    let blob = build_wifi_pack_bytes(&files)?;
    if let Some(p) = out_path.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    fs::write(out_path, &blob).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    let wifi_count = files
        .iter()
        .filter(|f| {
            f.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("iwlwifi-")
        })
        .count();
    let bt_count = files
        .iter()
        .filter(|f| f.file_name().unwrap().to_string_lossy().starts_with("ibt-"))
        .count();
    println!(
        "[wifi.firmware.pack] files={} wifi={} bt={} bytes={} out={}",
        files.len(),
        wifi_count,
        bt_count,
        blob.len(),
        out_path.display()
    );
    Ok(())
}

fn collect_wifi_bt_bytes_checked(
    wifi_dir: &Path,
    bt_dir: &Path,
    enforce_pins: bool,
) -> Result<Vec<PathBuf>, String> {
    let files = collect_wifi_bt_files(wifi_dir, bt_dir);
    if !enforce_pins {
        return Ok(files);
    }
    let mut verified = Vec::with_capacity(files.len());
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy();
        let expected = WIFI_PINS
            .iter()
            .chain(BT_PINS.iter())
            .find(|(n, _)| *n == name.as_ref())
            .map(|(_, h)| *h);
        if let Some(pin) = expected {
            let actual = sha256_hex(&fs::read(&f).map_err(|e| e.to_string())?);
            if actual != pin {
                eprintln!("[wifi.firmware] note: skipping corrupt cached file {name}");
                continue;
            }
        }
        verified.push(f);
    }
    Ok(verified)
}

pub fn run_wifi_stage(root: &Path) -> Result<(), String> {
    let wifi_dir = root.join("target/wifi-firmware");
    let bt_dir = root.join("target/bt-firmware");
    let _ = fs::create_dir_all(&wifi_dir);
    let _ = fs::create_dir_all(&bt_dir);
    let files = collect_wifi_bt_bytes_checked(&wifi_dir, &bt_dir, true)?;
    let wifi_present = WIFI_PINS
        .iter()
        .all(|(n, _)| files.iter().any(|f| f.file_name().unwrap() == *n));
    let bt_present = BT_PINS
        .iter()
        .all(|(n, _)| files.iter().any(|f| f.file_name().unwrap() == *n));
    if !wifi_present {
        println!("[wifi.firmware] note: fetch incomplete; the pack holds only the files present");
    }
    if !bt_present {
        println!("[bt.firmware] note: fetch incomplete; the pack holds only the files present");
    }
    let out_path = root.join("iso_root/firmware/wifi.pack");
    let blob = build_wifi_pack_bytes(&files)?;
    if let Some(p) = out_path.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    fs::write(&out_path, &blob).map_err(|e| e.to_string())?;
    let wifi_count = files
        .iter()
        .filter(|f| {
            f.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("iwlwifi-")
        })
        .count();
    let bt_count = files
        .iter()
        .filter(|f| f.file_name().unwrap().to_string_lossy().starts_with("ibt-"))
        .count();
    println!(
        "[wifi.firmware.pack] files={} wifi={} bt={} bytes={} out={}",
        files.len(),
        wifi_count,
        bt_count,
        blob.len(),
        out_path.display()
    );
    Ok(())
}

pub fn build_nvidia_pack_bytes(files: &[PathBuf]) -> Result<Vec<u8>, String> {
    let mut header = Vec::new();
    header.extend_from_slice(NV_MAGIC);
    header.extend_from_slice(&(files.len() as u32).to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());

    let start = (header.len() + ENTRY_BYTES * files.len()).div_ceil(PAGE) * PAGE;
    let mut data = Vec::new();

    for f in files {
        let fname = f.file_name().unwrap().to_string_lossy();
        let name_bytes = fname.as_bytes();
        if name_bytes.len() >= NAME_BYTES {
            return Err(format!("firmware name too long: {fname}"));
        }
        let raw = fs::read(f).map_err(|e| format!("read {}: {e}", f.display()))?;
        let offset = (start + data.len()) as u32;
        let mut padded_name = [0u8; NAME_BYTES];
        padded_name[..name_bytes.len()].copy_from_slice(name_bytes);
        header.extend_from_slice(&padded_name);
        header.extend_from_slice(&0u32.to_le_bytes()); // raw uncompressed
        header.extend_from_slice(&offset.to_le_bytes());
        header.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        header.extend_from_slice(&sha256_bytes(&raw));

        data.extend_from_slice(&raw);
        let pad = (PAGE - (data.len() % PAGE)) % PAGE;
        data.resize(data.len() + pad, 0);
    }

    header.resize(start, 0);
    header.extend_from_slice(&data);
    Ok(header)
}

pub fn make_nvidia_firmware_pack(nv_dir: &Path, out_path: &Path) -> Result<(), String> {
    let mut files: Vec<PathBuf> = NV_FILES
        .iter()
        .map(|n| nv_dir.join(n))
        .filter(|p| p.is_file())
        .collect();
    let bin_count = files
        .iter()
        .filter(|p| p.file_name().unwrap().to_string_lossy().ends_with(".bin"))
        .count();
    if bin_count != 4 {
        files.clear();
    }
    let blob = build_nvidia_pack_bytes(&files)?;
    if let Some(p) = out_path.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    fs::write(out_path, &blob).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    println!(
        "[nvidia.firmware.pack] files={} bytes={} out={}",
        files.len(),
        blob.len(),
        out_path.display()
    );
    Ok(())
}

pub fn run_nvidia_stage(root: &Path) -> Result<(), String> {
    let nv_dir = root.join("target/nvidia-firmware");
    let _ = fs::create_dir_all(&nv_dir);
    let mut all_pinned_ok = true;
    for &(name, pin) in NV_PINS {
        let p = nv_dir.join(name);
        if !p.is_file() {
            all_pinned_ok = false;
            break;
        }
        let actual = sha256_hex(&fs::read(&p).map_err(|e| e.to_string())?);
        if actual != pin {
            all_pinned_ok = false;
            break;
        }
    }
    if !all_pinned_ok {
        println!("[nvidia.firmware] note: fetch incomplete; the pack is empty");
        let empty = build_nvidia_pack_bytes(&[])?;
        let out_path = root.join("iso_root/firmware/NVGSP.PAK");
        if let Some(p) = out_path.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        fs::write(&out_path, &empty).map_err(|e| e.to_string())?;
        println!(
            "[nvidia.firmware.pack] files=0 bytes={} out={}",
            empty.len(),
            out_path.display()
        );
        return Ok(());
    }
    make_nvidia_firmware_pack(&nv_dir, &root.join("iso_root/firmware/NVGSP.PAK"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deflate::inflate_raw;

    #[test]
    fn packs_wifi_compressed_and_bt_stored_identically() {
        let dir = std::env::temp_dir().join(format!("sexbuild-fw-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let wifi = dir.join("wifi");
        let bt = dir.join("bt");
        fs::create_dir_all(&wifi).unwrap();
        fs::create_dir_all(&bt).unwrap();

        fs::write(
            wifi.join("iwlwifi-ty-a0-gf-a0-89.ucode"),
            vec![b'W'; 80 * 1024],
        )
        .unwrap();
        fs::write(wifi.join("iwlwifi-ty-a0-gf-a0.pnvm"), b"pnvm-data").unwrap();
        fs::write(wifi.join("iwlwifi-incomplete.part"), b"skip").unwrap();
        fs::write(bt.join("ibt-0041-0041.sfi"), vec![b'B'; 80 * 1024]).unwrap();
        fs::write(bt.join("ibt-0041-0041.ddc"), b"ddc-data").unwrap();
        fs::write(bt.join("ibt-incomplete.part"), b"skip").unwrap();

        let files = collect_wifi_bt_files(&wifi, &bt);
        let names: Vec<String> = files
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "ibt-0041-0041.ddc",
                "ibt-0041-0041.sfi",
                "iwlwifi-ty-a0-gf-a0-89.ucode",
                "iwlwifi-ty-a0-gf-a0.pnvm",
            ]
        );

        let blob = build_wifi_pack_bytes(&files).unwrap();
        assert_eq!(&blob[..8], b"SEXWIFW2");
        let count = u32::from_le_bytes(blob[8..12].try_into().unwrap()) as usize;
        assert_eq!(count, 4);

        let read_entry = |i: usize| -> (String, u32, &[u8]) {
            let e = &blob[16 + i * 88..16 + (i + 1) * 88];
            let nul = e[..44].iter().position(|&b| b == 0).unwrap_or(44);
            let name = std::str::from_utf8(&e[..nul]).unwrap().to_string();
            let inflated = u32::from_le_bytes(e[44..48].try_into().unwrap());
            let off = u32::from_le_bytes(e[48..52].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(e[52..56].try_into().unwrap()) as usize;
            (name, inflated, &blob[off..off + len])
        };

        let (_, bt_sfi_inf, bt_sfi_body) = read_entry(1);
        assert_eq!(bt_sfi_inf, 0);
        assert_eq!(bt_sfi_body, vec![b'B'; 80 * 1024].as_slice());

        let (_, wifi_inf, wifi_body) = read_entry(2);
        assert_eq!(wifi_inf, 80 * 1024);
        assert!(wifi_body.len() < 1024);
        assert_eq!(inflate_raw(wifi_body).unwrap(), vec![b'W'; 80 * 1024]);

        let _ = fs::remove_dir_all(&dir);
    }
}
