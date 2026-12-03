// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

/// Minimal `sex-pkg` root helpers required by `build_cache.rs` and `lockfile_audit.rs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub [u32; 4]);

impl core::fmt::Display for Version {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        use core::fmt::Write;
        let last = self.0.iter().rposition(|x| *x != 0).unwrap_or(0).max(1);
        for (i, x) in self.0[..=last].iter().enumerate() {
            if i > 0 {
                f.write_char('.')?;
            }
            write!(f, "{x}")?;
        }
        Ok(())
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0xf) as usize] as char);
    }
    out
}

pub(crate) fn unhex<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
    if bytes.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = match bytes[2 * i] {
            b'0'..=b'9' => bytes[2 * i] - b'0',
            b'a'..=b'f' => bytes[2 * i] - b'a' + 10,
            b'A'..=b'F' => bytes[2 * i] - b'A' + 10,
            _ => return None,
        };
        let lo = match bytes[2 * i + 1] {
            b'0'..=b'9' => bytes[2 * i + 1] - b'0',
            b'a'..=b'f' => bytes[2 * i + 1] - b'a' + 10,
            b'A'..=b'F' => bytes[2 * i + 1] - b'A' + 10,
            _ => return None,
        };
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

#[allow(dead_code)]
#[path = "../../crates/sex-pkg/src/build_cache.rs"]
mod build_cache;

#[allow(dead_code)]
#[path = "../../crates/sex-pkg/src/lockfile_audit.rs"]
mod lockfile_audit;

use build_cache::{sha256, BuildArtifactCache, BuildFingerprint, BuildInputs};
use lockfile_audit::{AdvisoryRule, LicensePolicy, LockedCrate, LockfileAuditor, Severity};
use sex_archive::tar_ustar_pax::{
    validate_safe_archive_path, validate_safe_symlink_target, TarBuilder, TarPolicy, TarReader,
};
use sex_archive::zip_safe::{ZipCompression, ZipPolicy, ZipReader, ZipWriter};
use sex_ssh::control_mux::{ControlMux, MuxChannelKind, MuxConfig};
use sex_ssh::ssh_agent::{
    decode_packet, decode_reply, encode_packet, encode_reply, AgentMsg, AllowAllCollar,
    DenyAllCollar, KeyConstraint, SshAgent,
};
use sex_vt::kitty_graphics::{
    decode_base64, encode_kitty_key, parse_kitty_apc, KeyEventType, KittyDeleteTarget,
    KittyGraphicsStore, KittyKey, KittyKeyboardStack, MAX_KEYBOARD_STACK_DEPTH,
};
use sex_vt::osc_hyperlinks::{
    is_safe_uri, parse_osc133, parse_osc8, Osc133Tracker, Osc8HyperlinkStore,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_ascii_string(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 44 {
                0..=25 => (b'a' + (b % 26)) as char,
                26..=35 => (b'0' + (b % 10)) as char,
                36 => ' ',
                37 => '-',
                38 => '_',
                39 => '.',
                40 => '/',
                41 => '(',
                42 => ')',
                _ => '+',
            };
            s.push(ch);
        }
        s
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

fn fuzz_sex_pkg_cache_and_sbom(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. BuildArtifactCache + BuildFingerprint order-independence and LRU cap invariant.
    let cap = ((cur.next_u16() as usize) % 512) + 32;
    let mut cache = BuildArtifactCache::new(cap);
    let mut fps = Vec::new();

    let n_items = ((cur.next_u8() as usize) % 10) + 1;
    for _ in 0..n_items {
        let s1 = (cur.next_ascii_string(12), sha256(&cur.next_bytes(16)));
        let s2 = (cur.next_ascii_string(12), sha256(&cur.next_bytes(16)));
        let inputs_a = BuildInputs {
            compiler_version: cur.next_ascii_string(12),
            target_triple: cur.next_ascii_string(16),
            flags: vec![cur.next_ascii_string(8), cur.next_ascii_string(8)],
            source_hashes: vec![s1.clone(), s2.clone()],
            dep_fingerprints: fps.iter().take(2).copied().collect(),
        };
        let mut inputs_b = inputs_a.clone();
        inputs_b.source_hashes.reverse();
        inputs_b.dep_fingerprints.reverse();
        let fp_a = BuildFingerprint::compute(&inputs_a);
        let fp_b = BuildFingerprint::compute(&inputs_b);
        assert_eq!(fp_a, fp_b, "fingerprint must be order-independent");

        let hex_str = fp_a.to_hex();
        assert_eq!(BuildFingerprint::from_hex(&hex_str), Some(fp_a));
        let _ = BuildFingerprint::from_hex(&cur.next_ascii_string(70));

        let payload = cur.next_bytes(128);
        let _ = cache.put(fp_a, payload, cur.next_ascii_string(16));
        assert!(cache.stats().current_bytes <= cap);
        fps.push(fp_a);
    }

    for fp in &fps {
        let _ = cache.contains(fp);
        if let Ok(Some(art)) = cache.get(fp) {
            assert!(art.verify_integrity());
            let _ = art.size_bytes();
        }
    }
    if let Some(first) = fps.first() {
        let _ = cache.remove(first);
    }
    let stats = cache.stats();
    let _ = stats.hit_rate();
    cache.clear();

    // 2. LockfileAuditor SPDX expression parser + advisory matching + CycloneDX SBOM export.
    let mut policy = LicensePolicy::default_permissive().allow_unlicensed(cur.next_bool());
    let extra_lic = cur.next_ascii_string(12);
    if !extra_lic.is_empty() {
        policy = policy.allow(extra_lic);
    }
    let _ = policy.allowed_licenses();

    let lossy_spdx = String::from_utf8_lossy(&data[..data.len().min(128)]);
    let _ = policy.is_allowed(&lossy_spdx);
    let _ = policy.is_allowed(&cur.next_ascii_string(48));

    let mut auditor = LockfileAuditor::new(policy);
    let sevs = [
        Severity::Low,
        Severity::Medium,
        Severity::High,
        Severity::Critical,
    ];
    auditor.add_advisory(AdvisoryRule {
        id: cur.next_ascii_string(16),
        crate_name: cur.next_ascii_string(12),
        min_affected: Some(Version([0, 1, 0, 0])),
        patched_version: Some(Version([1, 2, 0, 0])),
        max_affected: None,
        severity: sevs[(cur.next_u8() as usize) % sevs.len()],
        title: cur.next_ascii_string(24),
    });

    let n_crates = ((cur.next_u8() as usize) % 6) + 1;
    let mut crates = Vec::with_capacity(n_crates);
    for _ in 0..n_crates {
        let ver = Version([
            (cur.next_u8() as u32) % 3,
            (cur.next_u8() as u32) % 10,
            (cur.next_u8() as u32) % 10,
            0,
        ]);
        let lic = match cur.next_u8() % 5 {
            0 => "MIT OR Apache-2.0".to_string(),
            1 => "GPL-3.0-only".to_string(),
            2 => "(MIT AND BSD-3-Clause)".to_string(),
            3 => String::new(),
            _ => cur.next_ascii_string(28),
        };
        let k = LockedCrate::new(
            cur.next_ascii_string(12),
            ver,
            lic,
            cur.next_ascii_string(16),
        )
        .with_source(cur.next_ascii_string(16))
        .with_yanked(cur.next_bool())
        .with_dependencies(vec![cur.next_ascii_string(12)]);
        let _ = k.bom_ref();
        crates.push(k);
    }

    let report = auditor.audit(&crates);
    let _ = report.is_clean();
    let _ = report.has_blocking_issues();
    let _ = report.total_findings();
    let sbom = auditor.export_cyclonedx_json("fuzz-app", "0.1.0", &crates);
    assert!(sbom.starts_with('{') && sbom.ends_with('}'));
}

fn fuzz_ssh_agent_and_control_mux(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Direct untrusted SSH agent wire packet/reply decode & execution.
    let _ = decode_packet(data);
    let _ = decode_reply(data);

    let mut agent = SshAgent::new();
    let mut allow = AllowAllCollar;
    let mut deny = DenyAllCollar;
    let mut now = 1_000u64;

    let mut seed = [0u8; 32];
    for b in &mut seed {
        *b = cur.next_u8();
    }
    let constraints = if cur.next_bool() {
        vec![KeyConstraint::LifetimeSecs(60), KeyConstraint::ConfirmCollar]
    } else {
        vec![KeyConstraint::LifetimeSecs(300)]
    };
    let blob = agent
        .add_ed25519_seed(seed, "fuzz-key", &constraints, now)
        .unwrap_or_default();

    // Feed raw untrusted packet bytes directly to handle_packet.
    let _ = agent.handle_packet(cur.remaining(), now, &mut deny);

    // Exercise structured message encode -> decode -> handle_packet round-trips.
    let msgs = [
        AgentMsg::RequestIdentities,
        AgentMsg::SignRequest {
            key_blob: blob.clone(),
            data: cur.next_bytes(32),
            flags: cur.next_u32(),
        },
        AgentMsg::Lock {
            passphrase: cur.next_bytes(12),
        },
        AgentMsg::Unlock {
            passphrase: cur.next_bytes(12),
        },
        AgentMsg::RemoveIdentity { key_blob: blob },
    ];
    for msg in msgs {
        now = now.saturating_add((cur.next_u8() as u64) % 40);
        let wire = encode_packet(&msg);
        if let Ok((decoded, _)) = decode_packet(&wire) {
            let reply = if cur.next_bool() {
                agent.handle_message(decoded, now, &mut allow)
            } else {
                agent.handle_message(decoded, now, &mut deny)
            };
            let reply_wire = encode_reply(&reply);
            let _ = decode_reply(&reply_wire);
        }
    }
    let _ = agent.prune_expired(now + 1000);
    let _ = agent.is_locked();
    let _ = agent.key_count();

    // 2. ControlMaster RFC 4254 multiplexer state machine + untrusted frame ingestion.
    let mut mux = ControlMux::new(MuxConfig::default(), now);
    let mut ch_ids = Vec::new();
    let n_open = ((cur.next_u8() as usize) % 4) + 1;
    for _ in 0..n_open {
        let kind = match cur.next_u8() % 4 {
            0 => MuxChannelKind::Shell {
                term: "xterm-256color".to_string(),
                cols: 80,
                rows: 24,
            },
            1 => MuxChannelKind::Exec {
                command: cur.next_ascii_string(20),
            },
            2 => MuxChannelKind::DirectTcpIp {
                host: cur.next_ascii_string(16),
                port: (cur.next_u16() as u32) % 65535,
                origin_addr: "127.0.0.1".to_string(),
                origin_port: 12345,
            },
            _ => MuxChannelKind::SubsystemSftp,
        };
        if let Ok(id) = mux.open_channel(kind, now) {
            ch_ids.push(id);
        }
    }

    // Feed untrusted raw frames directly to receive_packet.
    let rem = cur.remaining();
    if !rem.is_empty() {
        let _ = mux.receive_packet(rem, now);
        for chunk in rem.chunks(24).take(8) {
            now = now.saturating_add(5);
            let _ = mux.receive_packet(chunk, now);
        }
    }

    for &id in &ch_ids {
        let _ = mux.send_data(id, &cur.next_bytes(32), now);
        let _ = mux.send_eof(id, now);
        let _ = mux.close_channel(id, now);
        let _ = mux.channel(id);
    }
    mux.tick(now + 100);
    let _ = mux.drain_outbound_packets();
    while mux.next_event().is_some() {}
    let _ = mux.master_state();
    let _ = mux.active_channel_count();
    let _ = mux.total_channels_opened();
    mux.shutdown();
}

fn fuzz_tar_and_zip_safe(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Direct path & symlink Zip-Slip validation with security invariants.
    for _ in 0..6 {
        let raw_path = cur.next_ascii_string(48);
        if let Ok(safe) = validate_safe_archive_path(&raw_path) {
            assert!(!safe.starts_with('/'));
            assert!(!safe.contains('\\'));
            assert!(!safe.contains('\0'));
            assert!(safe.split('/').all(|s| s != ".."));
            let target = cur.next_ascii_string(48);
            let _ = validate_safe_symlink_target(&safe, &target);
        }
    }
    let lossy = String::from_utf8_lossy(&data[..data.len().min(128)]);
    let _ = validate_safe_archive_path(&lossy);

    // 2. Untrusted raw TAR parsing under tight resource policy.
    let tar_policy = TarPolicy {
        max_entry_bytes: 64 * 1024,
        max_total_bytes: 128 * 1024,
        max_entries: 64,
    };
    let _ = TarReader::with_policy(data, tar_policy).read_all();

    // 3. Untrusted raw ZIP parsing & extraction under tight anti-Zip-Bomb policy.
    let zip_policy = ZipPolicy {
        max_ratio: 20,
        max_entry_bytes: 64 * 1024,
        max_total_bytes: 128 * 1024,
        max_entries: 64,
    };
    if let Ok(reader) = ZipReader::open_with_policy(data, zip_policy) {
        let count = reader.entries().len().min(8);
        for i in 0..count {
            let _ = reader.extract(i);
        }
        let _ = reader.extract_all();
    }

    // 4. TarBuilder & ZipWriter round-trip with fuzzed paths & payloads.
    let mut tb = TarBuilder::new();
    let p1 = format!("dir/{}.txt", cur.next_ascii_string(10));
    let _ = tb.add_dir("dir", 0o755, 1_700_000_000);
    let _ = tb.add_file(&p1, &cur.next_bytes(48), 0o644, 1_700_000_000);
    let _ = tb.add_symlink("dir/link", &cur.next_ascii_string(16), 0o777, 1_700_000_000);
    let tar_bytes = tb.finish();
    let _ = TarReader::with_policy(&tar_bytes, tar_policy).read_all();

    let mut zw = ZipWriter::new();
    let _ = zw.add_dir("dir/");
    let comp = if cur.next_bool() {
        ZipCompression::Deflate
    } else {
        ZipCompression::Stored
    };
    let _ = zw.add_file(&p1, &cur.next_bytes(64), comp);
    let _ = zw.add_symlink("dir/link", &cur.next_ascii_string(16));
    let zip_bytes = zw.finish();
    if let Ok(zr) = ZipReader::open_with_policy(&zip_bytes, zip_policy) {
        let _ = zr.extract_all();
    }
}

fn fuzz_vt_kitty_and_osc(data: &[u8]) {
    let mut cur = ByteCursor::new(data);

    // 1. Direct Kitty Graphics APC & Base64 parsing + bounded memory store invariant.
    let _ = parse_kitty_apc(data);
    let mut b64_out = Vec::new();
    let _ = decode_base64(&data[..data.len().min(512)], &mut b64_out);

    let mem_cap = 8 * 1024;
    let mut store = KittyGraphicsStore::with_memory_limit(mem_cap);
    let _ = store.process_apc(data, 0, 0);
    // Also test chunks split on ESC so multi-APC streams get exercised.
    for (idx, chunk) in data.split(|&b| b == b'\n').take(8).enumerate() {
        let _ = store.process_apc(chunk, idx % 80, idx % 24);
        assert!(store.memory_used() <= store.memory_limit());
    }
    let _ = store.image_count();
    let _ = store.has_pending_transfer();
    let _ = store.placements();
    let _ = store.placements_at((cur.next_u8() as usize) % 80, (cur.next_u8() as usize) % 24);
    let _ = store.get_image(cur.next_u32() % 16);
    let _ = store.peek_image(cur.next_u32() % 16);
    store.delete(match cur.next_u8() % 6 {
        0 => KittyDeleteTarget::All {
            free_data: cur.next_bool(),
        },
        1 => KittyDeleteTarget::ById {
            id: cur.next_u32() % 16,
            placement_id: None,
            free_data: cur.next_bool(),
        },
        2 => KittyDeleteTarget::AtCursor {
            col: (cur.next_u8() as usize) % 80,
            row: (cur.next_u8() as usize) % 24,
            free_data: cur.next_bool(),
        },
        3 => KittyDeleteTarget::Column {
            col: (cur.next_u8() as usize) % 80,
            free_data: cur.next_bool(),
        },
        4 => KittyDeleteTarget::Row {
            row: (cur.next_u8() as usize) % 24,
            free_data: cur.next_bool(),
        },
        _ => KittyDeleteTarget::ZIndex {
            z: cur.next_u8() as i8 as i32,
            free_data: cur.next_bool(),
        },
    });
    assert!(store.memory_used() <= store.memory_limit());

    // 2. Kitty Keyboard Protocol stack & key encoder.
    let mut kstack = KittyKeyboardStack::new();
    let kops = ((cur.next_u8() as usize) % 20) + 1;
    for _ in 0..kops {
        match cur.next_u8() % 4 {
            0 => kstack.push(cur.next_u8()),
            1 => kstack.pop((cur.next_u8() as usize) % 8),
            2 => kstack.set_mode(cur.next_u8(), cur.next_u8() % 4),
            _ => {
                let _ = kstack.query_reply();
            }
        }
        assert!(kstack.len() <= MAX_KEYBOARD_STACK_DEPTH);
    }
    let key = KittyKey {
        codepoint: cur.next_u32() % 0x110000,
        shifted_codepoint: if cur.next_bool() {
            Some(cur.next_u32() % 128)
        } else {
            None
        },
        base_layout_codepoint: if cur.next_bool() {
            Some(cur.next_u32() % 128)
        } else {
            None
        },
        modifiers: cur.next_u8(),
        event_type: match cur.next_u8() % 3 {
            0 => KeyEventType::Press,
            1 => KeyEventType::Repeat,
            _ => KeyEventType::Release,
        },
        text: char::from_u32((cur.next_u8() as u32 % 95) + 32),
    };
    let _ = encode_kitty_key(&key, kstack.current());
    kstack.reset();

    // 3. OSC 8 Hyperlinks & OSC 133 Shell Integration markers.
    let lossy = String::from_utf8_lossy(&data[..data.len().min(256)]);
    let _ = is_safe_uri(&lossy);
    let _ = parse_osc8(data);
    let _ = parse_osc133(data);

    let mut links = Osc8HyperlinkStore::with_capacity(32);
    let mut blocks = Osc133Tracker::with_capacity(32);
    for (row, line) in data.split(|&b| b == b'\n').take(16).enumerate() {
        let _ = links.feed_osc8(line);
        links.record_cell(row, row % 40);
        links.record_span(row, 0, (row % 20) + 1);
        let _ = links.active_link();
        let _ = links.hit_test(row, row % 40);
        let _ = links.hit_test_span(row, 0);
        let _ = blocks.feed_osc133(line, row);
    }
    let _ = links.spans_for_link(1);
    links.prune_before_row(4);
    let _ = blocks.blocks();
    let _ = blocks.jump_previous_prompt(10);
    let _ = blocks.jump_next_prompt(0);
    let _ = blocks.exit_badge_at(2);
    let _ = blocks.gutter_badges();
    blocks.prune_before_row(4);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    match data[0] % 4 {
        0 => fuzz_sex_pkg_cache_and_sbom(&data[1..]),
        1 => fuzz_ssh_agent_and_control_mux(&data[1..]),
        2 => fuzz_tar_and_zip_safe(&data[1..]),
        _ => fuzz_vt_kitty_and_osc(&data[1..]),
    }
});
