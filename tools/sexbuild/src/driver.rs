// SPDX-License-Identifier: GPL-3.0-only
//! Stage 1 Driver: Pure-Rust ports of `scripts/entrypoint_build.sh` and
//! `scripts/sexos_build_trace.sh`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::checks::{check_architectural_truth, check_nonunix_target, check_tls_platform};
use crate::elf_keys::{scan_file, strip_recording_boot};
use crate::fat::make_boot_image;
use crate::firmware::{run_nvidia_stage, run_wifi_stage};
use crate::iso9660::build_iso;
use crate::limine_bios::{bios_install_default, patch_limine_paths};
use crate::os;
use crate::pipeline_guard::run_pipeline_guard;
use crate::receipts;
use crate::sha256::sha256_file_hex;
use crate::std_overlay::prepare_sex_std_source;
use crate::toml::{parse_str as parse_toml, Table, Value};

/// Exact 95 ABI input files in the exact declaration order of `scripts/entrypoint_build.sh`.
pub const ABI_INPUTS: &[&str] = &[
    "kernel/src/syscalls/mod.rs",
    "kernel/src/interrupts.rs",
    "kernel/src/capability_slot.rs",
    "kernel/src/capability.rs",
    "kernel/src/capability_table.rs",
    "kernel/src/boot_network_state.rs",
    "kernel/src/boot_network.rs",
    "kernel/src/pci_command.rs",
    "crates/sex-pdx/src/virtio.rs",
    "crates/sex-pdx/src/dma_lend.rs",
    "crates/sex-pdx/src/device.rs",
    "crates/sex-pdx/src/usb_disk.rs",
    "crates/sex-pdx/src/usb_net.rs",
    "kernel/src/entropy_source.rs",
    "kernel/src/clock_source.rs",
    "kernel/src/crash_log.rs",
    "kernel/src/service_restart.rs",
    "kernel/src/trust_source.rs",
    "kernel/src/ipc_ring.rs",
    "crates/sex-net-config/src/lib.rs",
    "crates/sex-pdx/src/network_config.rs",
    "crates/sex-pdx/src/network_job.rs",
    "crates/sex-pdx/src/entropy_source.rs",
    "crates/sex-pdx/src/clock_source.rs",
    "crates/silkbar-model/src/lib.rs",
    "crates/silkbar-model/src/civil_clock.rs",
    "crates/sex-pdx/src/trust_source.rs",
    "crates/sex-pdx/src/trust_policy.rs",
    "crates/sex-trust-config/src/lib.rs",
    "crates/sex-pdx/src/certificate_time.rs",
    "crates/sex-pdx/src/entropy_seed.rs",
    "kernel/src/boot_display_state.rs",
    "crates/sex-pdx/src/display_boot.rs",
    "crates/sex-pdx/src/display_frames.rs",
    "kernel/src/history_recovery.rs",
    "crates/sex-pdx/src/lib.rs",
    "crates/sex-pdx/src/input_diagnostics.rs",
    "crates/sex-pdx/src/autofill.rs",
    "crates/sex-pdx/src/restricted_job.rs",
    "crates/sex-pdx/src/restricted_helper.rs",
    "crates/sex-pdx/src/restricted_helper_journal.rs",
    "crates/sex-pdx/src/restricted_helper_provider.rs",
    "crates/sex-pdx/src/uiir.rs",
    "crates/sex-pdx/src/app_catalog.rs",
    "crates/sex-pdx/src/browser_sources.rs",
    "crates/sex-pdx/src/pagefault.rs",
    "crates/sex-pdx/src/display_ready.rs",
    "crates/sex-pdx/src/shell_ready.rs",
    "crates/sex-pdx/src/memory_region.rs",
    "crates/sex-pdx/src/screen_capture.rs",
    "crates/sex-pdx/src/desktop_recording.rs",
    "crates/sex-pdx/src/desktop_recording_capture.rs",
    "crates/sex-pdx/src/recording_frame_bank.rs",
    "crates/sex-pdx/src/paging.rs",
    "crates/sex-pdx/src/app_lifecycle.rs",
    "crates/sex-pdx/src/spindle_view.rs",
    "crates/sex-pdx/src/spindle_status.rs",
    "crates/sex-pdx/src/spindle_history.rs",
    "crates/sex-pdx/src/desktop_style.rs",
    "crates/sex-pdx/src/text_batch.rs",
    "crates/sex-pdx/src/text_region.rs",
    "crates/sex-pdx/src/organs.rs",
    "crates/sex-pdx/src/program_store.rs",
    "crates/sex-pdx/src/crash_log.rs",
    "crates/sex-pdx/src/program_memory.rs",
    "crates/sex-pdx/src/denim.rs",
    "crates/sex-pdx/src/fs.rs",
    "crates/sex-pdx/src/web.rs",
    "crates/sex-pdx/src/text_selection.rs",
    "crates/sex-pdx/src/text_encoding.rs",
    "crates/sex-pdx/src/clipboard.rs",
    "crates/sex-pdx/src/clipboard_client.rs",
    "crates/sex-pdx/src/app_key.rs",
    "crates/sex-pdx/src/app_scroll.rs",
    "crates/sex-pdx/src/bitmap_batch.rs",
    "crates/sex-pdx/src/document_view.rs",
    "crates/sex-pdx/src/document.rs",
    "crates/sex-pdx/src/document_buffer.rs",
    "crates/sex-pdx/src/document_snapshot.rs",
    "kernel/src/boot_memory.rs",
    "crates/sex-pdx/src/spindle_probe.rs",
    "crates/sex-pdx/src/history_recovery.rs",
    "kernel/src/paging_state.rs",
    "crates/sex-program-rules/src/app_resource_state.rs",
    "kernel/src/app_resources.rs",
    "crates/sex-program-rules/src/app_catalog_state.rs",
    "kernel/src/fault_transaction.rs",
    "kernel/src/ipc.rs",
    "kernel/src/ipc/sender.rs",
    "kernel/src/ipc/mailbox.rs",
    "kernel/src/ipc_v2/inbox.rs",
    "kernel/src/vmx.rs",
    "kernel/src/svm.rs",
    "crates/sex-pdx/src/vm.rs",
];

fn validate_contract(root: &Path) -> Result<(), String> {
    let contract_path = root.join("sexos_contract.toml");
    if !contract_path.is_file() {
        return Err("[FAIL] missing contract: sexos_contract.toml".to_string());
    }
    let raw = fs::read_to_string(&contract_path)
        .map_err(|e| format!("[FAIL] read sexos_contract.toml: {e}"))?;
    let parsed =
        parse_toml(&raw).map_err(|e| format!("[FAIL] invalid sexos_contract.toml: {e}"))?;

    if !parsed.contains_key("contract") {
        return Err("[FAIL] contract section missing".to_string());
    }
    let ipc = parsed
        .get("ipc")
        .and_then(Value::as_table)
        .ok_or_else(|| "[FAIL] ipc section missing".to_string())?;
    if ipc.get("transport").and_then(Value::as_str) != Some("register-only") {
        return Err("[FAIL] ipc transport must be register-only".to_string());
    }
    if ipc.get("legacy_struct_return").and_then(Value::as_bool) != Some(false) {
        return Err("[FAIL] legacy_struct_return must be false".to_string());
    }
    if ipc.get("legacy_r9_path").and_then(Value::as_bool) != Some(false) {
        return Err("[FAIL] legacy_r9_path must be false".to_string());
    }
    let pdx_call = ipc
        .get("pdx_call")
        .and_then(Value::as_table)
        .ok_or_else(|| "[FAIL] ipc.pdx_call section missing".to_string())?;
    if pdx_call.get("status_reg").and_then(Value::as_str) != Some("rax") {
        return Err("[FAIL] pdx_call status_reg must be rax".to_string());
    }
    if pdx_call.get("value_reg").and_then(Value::as_str) != Some("rsi") {
        return Err("[FAIL] pdx_call value_reg must be rsi".to_string());
    }
    Ok(())
}

fn validate_silk_de_gates(root: &Path) -> Result<(), String> {
    let checks = [
        (
            "crates/silkbar-model/src/lib.rs",
            "pub fn validate_deterministic_vectors(",
            "silkbar-model missing validate_deterministic_vectors",
        ),
        (
            "servers/silkbar/src/main.rs",
            "validate_silkbar_contract()",
            "silkbar startup must enforce deterministic vectors gate",
        ),
        (
            "servers/sexdisplay/src/main.rs",
            "validate_silkbar_contract()",
            "sexdisplay startup must enforce deterministic vectors gate",
        ),
    ];
    for (rel, needle, msg) in checks {
        let content = fs::read_to_string(root.join(rel)).map_err(|_| format!("[FAIL] {msg}"))?;
        if !content.contains(needle) {
            return Err(format!("[FAIL] {msg}"));
        }
    }
    Ok(())
}

fn verify_abi_inputs_and_freeze(
    root: &Path,
    spec: &Table,
    build_root_str: &str,
) -> Result<(String, String), String> {
    let expected_contract_hash = spec
        .get("spec")
        .and_then(|s| s.get("contract_sha256"))
        .or_else(|| spec.get("contract_sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| "[FAIL] missing contract_sha256 in spec".to_string())?;
    let contract_path = root.join("sexos_contract.toml");
    let actual_contract_hash = sha256_file_hex(&contract_path)
        .map_err(|e| format!("[FAIL] sha256 sexos_contract.toml: {e}"))?;
    if expected_contract_hash != actual_contract_hash {
        return Err("[FAIL] contract hash mismatch vs spec".to_string());
    }

    let abi_manifest_path = root.join("spec/abi_inputs.sha256");
    if !abi_manifest_path.is_file() {
        return Err("[FAIL] missing spec/abi_inputs.sha256".to_string());
    }
    let manifest_raw = fs::read_to_string(&abi_manifest_path)
        .map_err(|e| format!("[FAIL] read spec/abi_inputs.sha256: {e}"))?;

    let mut expected_rows: Vec<(String, String)> = Vec::new();
    for line in manifest_raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Some((hash, rest)) = line.split_once("  ") else {
            return Err(format!(
                "[FAIL] malformed line in spec/abi_inputs.sha256: {line}"
            ));
        };
        expected_rows.push((rest.trim().to_string(), format!("{hash}  {}", rest.trim())));
    }
    expected_rows.sort_by(|a, b| a.0.cmp(&b.0));

    let mut ordered_abi_lines = Vec::with_capacity(ABI_INPUTS.len());
    let mut actual_rows: Vec<(String, String)> = Vec::with_capacity(ABI_INPUTS.len());
    for &rel in ABI_INPUTS {
        let digest = sha256_file_hex(&root.join(rel))
            .map_err(|e| format!("[FAIL] missing or unreadable ABI input {rel}: {e}"))?;
        let formatted = format!("{digest}  {rel}");
        ordered_abi_lines.push(formatted.clone());
        actual_rows.push((rel.to_string(), formatted));
    }
    actual_rows.sort_by(|a, b| a.0.cmp(&b.0));

    let exp_joined: Vec<&str> = expected_rows.iter().map(|r| r.1.as_str()).collect();
    let act_joined: Vec<&str> = actual_rows.iter().map(|r| r.1.as_str()).collect();
    if exp_joined != act_joined {
        for i in 0..exp_joined.len().max(act_joined.len()) {
            let e = exp_joined.get(i).copied().unwrap_or("<none>");
            let a = act_joined.get(i).copied().unwrap_or("<none>");
            if e != a {
                eprintln!("- {e}\n+ {a}");
            }
        }
        return Err("[FAIL] ABI inputs differ from spec/abi_inputs.sha256 (run scripts/update_abi_hashes.sh if the ABI change is deliberate)".to_string());
    }

    // Freeze `.sexos_snapshot/{contract.snapshot.toml, abi.snapshot.lock}`
    let snap_dir = root.join(".sexos_snapshot");
    fs::create_dir_all(&snap_dir).map_err(|e| e.to_string())?;
    let contract_snap = snap_dir.join("contract.snapshot.toml");
    let abi_snap = snap_dir.join("abi.snapshot.lock");
    let _ = os::remove_file_force(&contract_snap);
    let _ = os::remove_file_force(&abi_snap);

    fs::copy(&contract_path, &contract_snap).map_err(|e| e.to_string())?;
    os::set_readonly(&contract_snap).map_err(|e| e.to_string())?;

    let mut lock_body = String::new();
    lock_body.push_str(&format!("build_root={build_root_str}\n"));
    for line in &ordered_abi_lines {
        lock_body.push_str(line);
        lock_body.push('\n');
    }
    lock_body.push_str(&format!("{actual_contract_hash}  sexos_contract.toml\n"));
    fs::write(&abi_snap, lock_body).map_err(|e| e.to_string())?;
    os::set_readonly(&abi_snap).map_err(|e| e.to_string())?;

    Ok((
        contract_snap.display().to_string(),
        abi_snap.display().to_string(),
    ))
}

/// Complete pure-Rust equivalent of `./scripts/entrypoint_build.sh`.
pub fn run_entrypoint(root: &Path) -> Result<(), String> {
    let canon_root = fs::canonicalize(root).map_err(|e| {
        format!(
            "[FAIL] cannot resolve repository root {}: {e}",
            root.display()
        )
    })?;
    let build_root = canon_root.join("tools/sexbuild").display().to_string();
    let spec_path = canon_root.join("sexos_build_spec.toml");

    println!("[SEXOS ENTRYPOINT] BUILD_ROOT={build_root}");
    if !spec_path.is_file() {
        return Err(format!(
            "[FAIL] missing build spec: {}",
            spec_path.display()
        ));
    }

    // 1) Pre-compile architectural, target, and TLS gates
    check_architectural_truth(&canon_root, false, None, (0, 1))?;
    check_nonunix_target(&canon_root)?;
    check_tls_platform(&canon_root)?;

    // 2) ABI/PKRU/FSM source guard (`sexos_pipeline.sh`)
    run_pipeline_guard(&canon_root, true)?;

    // 3) Contract & deterministic SilkBar gates + snapshot freeze
    validate_contract(&canon_root)?;
    validate_silk_de_gates(&canon_root)?;

    let spec_raw = fs::read_to_string(&spec_path)
        .map_err(|e| format!("[FAIL] read {}: {e}", spec_path.display()))?;
    let spec = parse_toml(&spec_raw)?;
    let (contract_snap, abi_snap) = verify_abi_inputs_and_freeze(&canon_root, &spec, &build_root)?;

    // 4) Execute sealed linear build trace
    let sealed_env = [
        ("SEXOS_ENTRYPOINT_ACTIVE", "1"),
        ("SEXOS_TRACE_ACTIVE", "1"),
        ("SEXOS_BUILD_ROOT", build_root.as_str()),
        ("SEXOS_CONTRACT_SNAPSHOT", contract_snap.as_str()),
        ("SEXOS_ABI_SNAPSHOT", abi_snap.as_str()),
        (
            "SEXOS_BUILD_SPEC",
            spec_path.to_str().unwrap_or("sexos_build_spec.toml"),
        ),
    ];
    run_trace_inner(&canon_root, &spec_path, true, &sealed_env)?;

    // 5) Build-time verification: staged `linen` must carry `linen.sexfiles100.audit.begin`
    let linen_path = canon_root.join("iso_root/servers/linen");
    let linen_bytes = fs::read(&linen_path)
        .map_err(|_| "[FAIL] [SEXOS ENTRYPOINT] ERROR: staged linen missing".to_string())?;
    let marker = b"linen.sexfiles100.audit.begin";
    if !linen_bytes.windows(marker.len()).any(|w| w == marker) {
        return Err(
            "[FAIL] [SEXOS ENTRYPOINT] ERROR: staged linen missing sexfiles100 markers".to_string(),
        );
    }
    println!("[SEXOS ENTRYPOINT] verification: staged linen markers present");
    println!("[SEXOS ENTRYPOINT] success");
    Ok(())
}

/// Complete pure-Rust equivalent of `./scripts/sexos_build_trace.sh <spec.toml>`.
pub fn run_trace(root: &Path, spec_path: &Path) -> Result<(), String> {
    if os::env_var("SEXOS_TRACE_ACTIVE").as_deref() != Some("1") {
        return Err(
            "[FAIL] sexbuild trace is sealed. invoke via `sexbuild` (or set SEXOS_TRACE_ACTIVE=1 in harness)"
                .to_string(),
        );
    }
    run_trace_inner(root, spec_path, true, &[])
}

fn extract_stage_rustflags(stage: &Table) -> Result<String, String> {
    match stage.get("rustflags") {
        None => Ok(String::new()),
        Some(Value::String(s)) => {
            if s.contains('\n') || s.contains('\r') {
                Err("invalid stage rustflags".to_string())
            } else {
                Ok(s.clone())
            }
        }
        Some(_) => Err("invalid stage rustflags".to_string()),
    }
}

/// Match the shell driver's opt-in Wild policy. The default keeps RUSTFLAGS byte-for-byte
/// identical; Wild is selected only for groups named by SEXOS_WILD_GROUPS.
fn apply_linker_hook(root: &Path, group: &str, rustflags: String) -> Result<String, String> {
    let mode = os::env_var("SEXOS_LINKER").unwrap_or_else(|| "rust-lld".to_string());
    if mode == "rust-lld" {
        return Ok(rustflags);
    }
    if mode != "wild" {
        return Err(format!("[FAIL] unsupported SEXOS_LINKER: {mode}"));
    }
    let groups = os::env_var("SEXOS_WILD_GROUPS").unwrap_or_else(|| "programs".to_string());
    let mut enabled = false;
    for item in groups.split(',').filter(|item| !item.is_empty()) {
        match item {
            "programs" | "std" | "servers" | "kernel" => enabled |= item == group,
            "all" => enabled = true,
            other => {
                return Err(format!(
                    "[FAIL] unsupported SEXOS_WILD_GROUPS entry: {other}"
                ))
            }
        }
    }
    if !enabled {
        return Ok(rustflags);
    }
    let binary = os::env_var("SEXOS_WILD_BIN")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("target/wild/bin/ld.wild"));
    let binary = if binary.is_absolute() {
        binary
    } else {
        root.join(binary)
    };
    if !binary.is_file() {
        return Err(format!(
            "[FAIL] SEXOS_LINKER=wild requested, missing executable {} (run scripts/install_wild.sh)",
            binary.display()
        ));
    }
    Ok(format!("-C linker={} {rustflags}", binary.display()))
}

fn run_trace_inner(
    root: &Path,
    spec_path: &Path,
    _trace_sealed: bool,
    extra_base_env: &[(&str, &str)],
) -> Result<(), String> {
    if !spec_path.is_file() {
        return Err(format!(
            "[FAIL] missing build spec: {}",
            spec_path.display()
        ));
    }
    let spec_text = fs::read_to_string(spec_path)
        .map_err(|e| format!("[FAIL] read {}: {e}", spec_path.display()))?;
    let spec = parse_toml(&spec_text)?;

    let default_target = spec
        .get("spec")
        .and_then(|s| s.get("target"))
        .or_else(|| spec.get("target"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "[FAIL] missing target in spec".to_string())?;

    // Enforce `[forbidden_env]` vars and prefixes
    let current_env = os::env_vars();
    if let Some(fenv) = spec.get("forbidden_env").and_then(Value::as_table) {
        if let Some(vars) = fenv.get("vars").and_then(Value::as_array) {
            for v in vars.iter().filter_map(Value::as_str) {
                if current_env.iter().any(|(k, _)| k == v) {
                    return Err(format!("[FAIL] forbidden branching env detected: {v}"));
                }
            }
        }
        if let Some(prefixes) = fenv.get("prefixes").and_then(Value::as_array) {
            for pfx in prefixes.iter().filter_map(Value::as_str) {
                if current_env.iter().any(|(k, _)| k.starts_with(pfx)) {
                    return Err(format!(
                        "[FAIL] forbidden conditional compilation surface: {pfx}*"
                    ));
                }
            }
        }
    }

    let allowed_crates: BTreeSet<String> = spec
        .get("allowed")
        .and_then(|a| a.get("crates"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    let stages = spec
        .get("stage")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "[FAIL] no stages declared in spec".to_string())?;

    // Cache `std_overlay` preparation across `x86_64-sex-std.json` stages in the same run
    let mut cached_std_src: Option<String> = None;

    println!("[SEXOS TRACE] deterministic sequence start");
    for stage_val in stages {
        let stage = stage_val
            .as_table()
            .ok_or_else(|| "[FAIL] malformed stage table".to_string())?;
        let sid = stage.get("id").and_then(Value::as_str).unwrap_or("");
        println!("[TRACE] stage={sid}");
        let action = stage
            .get("action")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "[FAIL] stage missing action".to_string())?;

        match action {
            "prep_iso_root" => {
                let _ = fs::remove_dir_all(root.join("iso_root"));
                let _ = fs::remove_dir_all(root.join("target/build-consumed-inputs"));
                for sub in ["servers", "apps", "programs", "boot/limine"] {
                    fs::create_dir_all(root.join("iso_root").join(sub))
                        .map_err(|e| format!("[FAIL] mkdir iso_root/{sub}: {e}"))?;
                }
            }
            "copy_limine" => {
                let dst_dir = root.join("iso_root/boot/limine");
                fs::create_dir_all(&dst_dir).map_err(|e| e.to_string())?;
                for name in [
                    "limine-bios-cd.bin",
                    "limine-uefi-cd.bin",
                    "limine-bios.sys",
                ] {
                    let s = root.join("limine").join(name);
                    let d = dst_dir.join(name);
                    fs::copy(&s, &d).map_err(|e| format!("[FAIL] copy {}: {e}", s.display()))?;
                }
                patch_limine_paths(&[
                    dst_dir.join("limine-bios-cd.bin"),
                    dst_dir.join("limine-bios.sys"),
                ])?;
            }
            "cargo_pkg" => {
                let pkg = stage
                    .get("package")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] cargo_pkg missing package".to_string())?;
                let src = stage
                    .get("source_artifact")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] cargo_pkg missing source_artifact".to_string())?;
                let dst = stage
                    .get("dest_artifact")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] cargo_pkg missing dest_artifact".to_string())?;
                let extra_rf = extract_stage_rustflags(stage)?;
                if !allowed_crates.contains(pkg) {
                    return Err(format!("[FAIL] package not in whitelist: {pkg}"));
                }

                // Exact RUSTFLAGS formatting matching `sexos_build_trace.sh` line 86
                let rf = apply_linker_hook(
                    root,
                    "kernel",
                    format!("-C link-arg=-Tkernel/linker.ld {extra_rf}"),
                )?;
                let mut envs: Vec<(&str, &str)> = extra_base_env.to_vec();
                envs.push(("RUSTFLAGS", rf.as_str()));

                let rc = os::run_tool_streaming(
                    "cargo",
                    &[
                        "build",
                        "--locked",
                        "-Z",
                        "build-std=core,compiler_builtins,alloc",
                        "-Z",
                        "build-std-features=compiler-builtins-mem",
                        "--package",
                        pkg,
                        "--target",
                        default_target,
                        "--release",
                    ],
                    root,
                    &envs,
                    &["SEXOS_SEXNET_PROOF_PROFILE", "__CARGO_TESTS_ONLY_SRC_ROOT"],
                )
                .map_err(|e| format!("[FAIL] cargo build {pkg}: {e}"))?;
                if rc != 0 {
                    return Err(format!("[FAIL] cargo build --package {pkg} exited {rc}"));
                }
                copy_artifact(root, src, dst)?;
            }
            "cargo_manifest" => {
                let manifest = stage
                    .get("manifest")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] cargo_manifest missing manifest".to_string())?;
                let src = stage
                    .get("source_artifact")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] cargo_manifest missing source_artifact".to_string())?;
                let dst = stage
                    .get("dest_artifact")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] cargo_manifest missing dest_artifact".to_string())?;
                let extra_rf = extract_stage_rustflags(stage)?;
                let stage_target = stage
                    .get("target")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_target);
                let stage_std = stage
                    .get("build_std")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("core,compiler_builtins,alloc");
                let stage_profile = stage
                    .get("profile")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("release");

                if !allowed_crates.contains(manifest) {
                    return Err(format!("[FAIL] manifest not in whitelist: {manifest}"));
                }

                receipts::begin(root, stage)?;

                let std_src_val: Option<String> = if stage_target == "x86_64-sex-std.json" {
                    if cached_std_src.is_none() {
                        let lib = prepare_sex_std_source(root, None)?;
                        cached_std_src = Some(lib.display().to_string());
                    }
                    cached_std_src.clone()
                } else {
                    None
                };

                let build_std_arg = format!("build-std={stage_std}");
                let cargo_args = [
                    "build",
                    "--locked",
                    "-Z",
                    build_std_arg.as_str(),
                    "-Z",
                    "build-std-features=compiler-builtins-mem",
                    "--manifest-path",
                    manifest,
                    "--target",
                    stage_target,
                    "--profile",
                    stage_profile,
                ];

                let group = match stage_target {
                    "x86_64-sex-app.json" => "programs",
                    "x86_64-sex-std.json" => "std",
                    _ => "servers",
                };
                let rf0 = apply_linker_hook(
                    root,
                    group,
                    format!("-C relocation-model=pic -C link-arg=-pie {extra_rf}"),
                )?;
                let mut envs0: Vec<(&str, &str)> = extra_base_env.to_vec();
                envs0.push(("RUSTFLAGS", rf0.as_str()));
                let mut unsets0 = vec!["SEXOS_SEXNET_PROOF_PROFILE"];
                if let Some(ref sroot) = std_src_val {
                    envs0.push(("__CARGO_TESTS_ONLY_SRC_ROOT", sroot.as_str()));
                } else {
                    unsets0.push("__CARGO_TESTS_ONLY_SRC_ROOT");
                }

                let rc = os::run_tool_streaming("cargo", &cargo_args, root, &envs0, &unsets0)
                    .map_err(|e| format!("[FAIL] cargo build {manifest}: {e}"))?;
                if rc != 0 {
                    return Err(format!("[FAIL] cargo build {manifest} exited {rc}"));
                }

                // Key-bytes check + deterministic layout seed retry (`seed = 1..=64`)
                let src_path = root.join(src);
                let mut seed = 0u32;
                loop {
                    let hits = scan_file(&src_path, false)?;
                    if hits.is_empty() {
                        break;
                    }
                    for h in &hits {
                        println!("{src}: {} {:#x}", h.region, h.address_or_offset);
                    }
                    seed += 1;
                    if seed > 64 {
                        return Err(format!(
                            "[FAIL] {src} holds a refused instruction at every layout tried"
                        ));
                    }
                    println!("[layout] {src}: linking again with SEX_LAYOUT_SEED={seed}");
                    let shuffle = if stage_target != "x86_64-sex-app.json"
                        && stage_target != "x86_64-sex-std.json"
                    {
                        format!(
                            "-C link-arg=--shuffle-sections=.rodata*={seed} -C link-arg=--shuffle-sections=.text*={seed}"
                        )
                    } else {
                        String::new()
                    };
                    let rf_retry = apply_linker_hook(
                        root,
                        group,
                        format!("-C relocation-model=pic -C link-arg=-pie {extra_rf} {shuffle}"),
                    )?;
                    let seed_str = seed.to_string();
                    let mut envs_retry: Vec<(&str, &str)> = extra_base_env.to_vec();
                    envs_retry.push(("SEX_LAYOUT_SEED", seed_str.as_str()));
                    envs_retry.push(("RUSTFLAGS", rf_retry.as_str()));
                    if let Some(ref sroot) = std_src_val {
                        envs_retry.push(("__CARGO_TESTS_ONLY_SRC_ROOT", sroot.as_str()));
                    }
                    let rc_retry =
                        os::run_tool_streaming("cargo", &cargo_args, root, &envs_retry, &unsets0)
                            .map_err(|e| format!("[FAIL] cargo retry {manifest}: {e}"))?;
                    if rc_retry != 0 {
                        return Err(format!(
                            "[FAIL] cargo build {manifest} (seed={seed}) exited {rc_retry}"
                        ));
                    }
                }

                copy_artifact(root, src, dst)?;
                receipts::finish(root, stage)?;
            }
            "sysroot_program" => {
                // C/C++ programs: an ordinary CMake project linked by the SexOS sysroot
                // (scripts/build_sysroot_program.sh, shared with the shell builder).
                let field = |k: &str| {
                    stage
                        .get(k)
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("[FAIL] sysroot_program missing {k}"))
                };
                let (project, program, dst) = (field("project")?, field("program")?, field("dest_artifact")?);
                let rc = os::run_tool_streaming(
                    "bash",
                    &["scripts/build_sysroot_program.sh", project, program, dst],
                    root,
                    extra_base_env,
                    &[],
                )
                .map_err(|e| format!("[FAIL] sysroot_program {program}: {e}"))?;
                if rc != 0 {
                    return Err(format!("[FAIL] sysroot_program {program} exited {rc}"));
                }
            }
            "copy_file" => {
                let src = stage
                    .get("src")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] copy_file missing src".to_string())?;
                let dst = stage
                    .get("dst")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "[FAIL] copy_file missing dst".to_string())?;
                copy_artifact(root, src, dst)?;
            }
            "wifi_firmware" => {
                run_wifi_stage(root)?;
            }
            "nvidia_firmware" => {
                run_nvidia_stage(root)?;
            }
            "boot_image" => {
                if os::env_var("SEXOS_RECORDER").as_deref() == Some("1") {
                    run_recorder_prep(root, extra_base_env)?;
                }
                make_boot_image(&root.join("iso_root"), &root.join("iso_root/boot.img"))?;
            }
            "package_iso" => {
                build_iso(&root.join("iso_root"), &root.join("sexos-v1.0.0.iso"))?;
            }
            "limine_bios_install" => {
                bios_install_default(&root.join("sexos-v1.0.0.iso"), root)?;
            }
            other => {
                return Err(format!(
                    "[FAIL] undeclared/unsupported action in spec: {other}"
                ));
            }
        }
    }

    println!("[SEXOS TRACE] deterministic sequence complete");
    Ok(())
}

fn copy_artifact(root: &Path, src: &str, dst: &str) -> Result<(), String> {
    let s = root.join(src);
    let d = root.join(dst);
    if let Some(parent) = d.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::copy(&s, &d).map_err(|e| format!("[FAIL] cp {} -> {}: {e}", s.display(), d.display()))?;
    Ok(())
}

fn run_recorder_prep(root: &Path, extra_base_env: &[(&str, &str)]) -> Result<(), String> {
    let ffmpeg_prefix = os::env_var("SEXOS_FFMPEG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("target/ffmpeg"));
    let marker = ffmpeg_prefix.join("sexos-recording-v1");
    let marker_val = fs::read_to_string(&marker).unwrap_or_default();
    if marker_val.trim() != "1" {
        return Err("[FAIL] recorder requires explicit encoder profile".to_string());
    }
    // Build `apps/record/Cargo.toml` directly via Cargo (replaces `scripts/build_record.sh`)
    let target_dir =
        os::env_var("SEXOS_RECORD_TARGET_DIR").unwrap_or_else(|| "target/record".to_string());
    let rf = apply_linker_hook(
        root,
        "programs",
        "-C relocation-model=pic -C link-arg=-pie".to_string(),
    )?;
    let mut envs: Vec<(&str, &str)> = extra_base_env.to_vec();
    envs.push(("SEXOS_RECORDER", "1"));
    envs.push(("CARGO_TARGET_DIR", target_dir.as_str()));
    envs.push(("RUSTFLAGS", rf.as_str()));
    let rc = os::run_tool_streaming(
        "cargo",
        &[
            "build",
            "--locked",
            "-Z",
            "build-std=core,compiler_builtins,alloc",
            "-Z",
            "build-std-features=compiler-builtins-mem",
            "--manifest-path",
            "apps/record/Cargo.toml",
            "--target",
            "x86_64-sex-app.json",
            "--release",
        ],
        root,
        &envs,
        &[],
    )
    .map_err(|e| e.to_string())?;
    if rc != 0 {
        return Err(format!("[FAIL] recorder cargo build exited {rc}"));
    }
    copy_artifact(
        root,
        &format!("{target_dir}/x86_64-sex-app/release/record"),
        "iso_root/programs/record",
    )?;
    let cfg_path = root.join("iso_root/limine.cfg");
    let cfg_text = fs::read_to_string(&cfg_path).map_err(|e| e.to_string())?;
    let anchor = "    MODULE_PATH=boot:///apps/hello";
    if !cfg_text.contains(anchor) || cfg_text.contains("/programs/record") {
        return Err("[FAIL] unexpected limine.cfg state for recorder injection".to_string());
    }
    let updated = cfg_text.replace(
        anchor,
        &format!("{anchor}\n    MODULE_PATH=boot:///programs/record"),
    );
    fs::write(&cfg_path, updated).map_err(|e| e.to_string())?;
    strip_recording_boot(
        &root.join("iso_root"),
        &root.join("iso_root/recording-stripping.json"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_str_unique;

    /// The shell build (`scripts/entrypoint_build.sh`) and this builder pin the same
    /// ABI inputs, and each one is a file: a kernel file renamed in one list only once
    /// passed every change-scoped run and failed the nightly image build.
    #[test]
    fn abi_inputs_are_the_shell_builds_and_exist() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let shell = fs::read_to_string(root.join("scripts/entrypoint_build.sh")).unwrap();
        let list = shell.split("\nABI_INPUTS=(\n").nth(1).expect("ABI_INPUTS=( in the shell build");
        let list = list.split("\n)").next().unwrap();
        let mut shell: Vec<&str> = list.split_whitespace().collect();
        let mut ours: Vec<&str> = ABI_INPUTS.to_vec();
        shell.sort_unstable();
        ours.sort_unstable();
        assert_eq!(ours, shell);
        for rel in ABI_INPUTS {
            assert!(root.join(rel).is_file(), "ABI input {rel} is not a file");
        }
    }

    #[test]
    fn trace_preserves_literal_escaped_empty_and_missing_flags_and_linker_hook() {
        let dir = std::env::temp_dir().join(format!("sexbuild-driver-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("out")).unwrap();
        fs::write(dir.join("artifact"), b"fixture").unwrap();

        // Mock `cargo` script recording exact `RUSTFLAGS` per invocation (just like `test_build_stage_flags.py`!)
        let mock_cargo = dir.join("bin/cargo");
        fs::write(
            &mock_cargo,
            "#!/bin/sh\nprintf '%s\\n' \"$RUSTFLAGS\" >> cargo_flags.txt\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&mock_cargo, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let spec = r#"
target = "x86_64-sex.json"
[allowed]
crates = ["fake/Cargo.toml", "kernel"]

[[stage]]
id = "s0"
action = "cargo_pkg"
package = "kernel"
source_artifact = "artifact"
dest_artifact = "out/s0"
rustflags = '--cfg getrandom_backend="custom" --cfg aes_force_soft'

[[stage]]
id = "s1"
action = "cargo_manifest"
manifest = "fake/Cargo.toml"
source_artifact = "artifact"
dest_artifact = "out/s1"
rustflags = "--cfg getrandom_backend=\"custom\""

[[stage]]
id = "s2"
action = "cargo_manifest"
manifest = "fake/Cargo.toml"
source_artifact = "artifact"
dest_artifact = "out/s2"
rustflags = ""

[[stage]]
id = "s3"
action = "cargo_manifest"
manifest = "fake/Cargo.toml"
source_artifact = "artifact"
dest_artifact = "out/s3"
"#;
        let spec_path = dir.join("spec.toml");
        fs::write(&spec_path, spec).unwrap();

        let orig_path = os::env_var("PATH").unwrap_or_default();
        let new_path = format!("{}:{orig_path}", dir.join("bin").display());

        // Run trace with mock cargo on PATH
        run_trace_inner(&dir, &spec_path, true, &[("PATH", new_path.as_str())]).unwrap();

        let recorded: Vec<String> = fs::read_to_string(dir.join("cargo_flags.txt"))
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(
            recorded,
            vec![
                "-C link-arg=-Tkernel/linker.ld --cfg getrandom_backend=\"custom\" --cfg aes_force_soft",
                "-C relocation-model=pic -C link-arg=-pie --cfg getrandom_backend=\"custom\"",
                "-C relocation-model=pic -C link-arg=-pie ",
                "-C relocation-model=pic -C link-arg=-pie ",
            ]
        );
        for i in 0..4 {
            assert!(dir.join(format!("out/s{i}")).is_file());
        }

        // Also test that consumed-input substitution during cargo is rejected!
        fs::create_dir_all(dir.join("iso_root/programs")).unwrap();
        fs::write(dir.join("iso_root/programs/moanplug"), b"orig-helper").unwrap();
        fs::write(
            &mock_cargo,
            "#!/bin/sh\nprintf 'tampered' > iso_root/programs/moanplug\n",
        )
        .unwrap();
        let tamper_spec = dir.join("tamper.toml");
        fs::write(
            &tamper_spec,
            r#"
target = "x86_64-sex.json"
[allowed]
crates = ["servers/sexfiles/Cargo.toml"]
[[stage]]
id = "build_sexfiles"
action = "cargo_manifest"
manifest = "servers/sexfiles/Cargo.toml"
source_artifact = "artifact"
dest_artifact = "out/sexfiles"
consumed_inputs = ["iso_root/programs/moanplug"]
"#,
        )
        .unwrap();
        let err =
            run_trace_inner(&dir, &tamper_spec, true, &[("PATH", new_path.as_str())]).unwrap_err();
        assert!(err.contains("consumed input changed during build stage"));
        let rec = parse_str_unique(
            &fs::read_to_string(dir.join("target/build-consumed-inputs/build_sexfiles.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(rec.get("complete").and_then(|v| v.as_bool()), Some(false));

        let _ = fs::remove_dir_all(&dir);
    }
}
