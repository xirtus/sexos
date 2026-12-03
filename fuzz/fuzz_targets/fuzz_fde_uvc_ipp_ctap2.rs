// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/crypto_extent.rs"]
mod crypto_extent;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/fde_vault.rs"]
mod fde_vault;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/mirror_raid.rs"]
mod mirror_raid;

#[allow(dead_code)]
#[path = "../../crates/sex-uvc/src/uvc15_pipeline.rs"]
mod uvc15_pipeline;

#[allow(dead_code)]
#[path = "../../crates/sex-uvc/src/isp_3a.rs"]
mod isp_3a;

#[allow(dead_code)]
#[path = "../../crates/sex-print/src/ipp_everywhere.rs"]
mod ipp_everywhere;

#[allow(dead_code)]
#[path = "../../crates/sex-print/src/spool_queue.rs"]
mod spool_queue;

#[allow(dead_code)]
#[path = "../../servers/sexusb/src/ctap2_hid.rs"]
mod ctap2_hid;

use ctap2_hid::{
    decode_ctap2_response, encode_client_pin, encode_get_assertion, encode_get_info,
    encode_make_credential, parse_get_info_cbor, ClientPinRequest, ClientPinSubCommand,
    CtapHidCmd, CtapHidCodec, CtapHidInitResponse, GetAssertionRequest, MakeCredentialRequest,
    RelyingParty, UserEntity, PACKET_SIZE,
};
use crypto_extent::NONCE_LEN;
use fde_vault::{
    blake2b_256, blake2b_512, Argon2Params, FdeVault, VaultHeader, MASTER_KEY_LEN, PCR_DIGEST_LEN,
    SALT_LEN,
};
use ipp_everywhere::{
    build_cancel_job, build_create_job, build_get_job_attributes, build_get_printer_attributes,
    build_print_job, build_send_document, build_validate_job, IppMessage, PaperSize,
    PrinterCapabilities,
};
use isp_3a::{Isp3aConfig, Isp3aController, PrivacyShutterMode};
use mirror_raid::{sha256, DiskState, MirrorPool};
use spool_queue::{
    expand_page_ranges, parse_page_ranges, ColorMode, DuplexMode, PrintOptions, PrintSpooler,
    RetryPolicy, SpoolFailure,
};
use uvc15_pipeline::{
    nv12_to_rgba8, yuv_to_rgba8, yuy2_to_rgba8, ColorMatrix, UvcFrameAssembler, UvcPacketHeader,
    UvcPixelFormat,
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

    #[allow(dead_code)]
    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_array<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        for slot in &mut out {
            *slot = self.next_u8();
        }
        out
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }

    fn next_ascii(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            s.push((b'a' + (b % 26)) as char);
        }
        s
    }
}

fn fuzz_fde_vault(data: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Direct SXFV v1 header deserialization and BLAKE2b digests.
    let _ = blake2b_256(data);
    let _ = blake2b_512(data);
    if let Ok(hdr) = VaultHeader::deserialize(data) {
        let serialized = hdr.serialize();
        let _ = VaultHeader::deserialize(&serialized);
    }
    if let Ok(mut parsed_vault) = FdeVault::from_bytes(data) {
        let rec_key = cur.next_array::<MASTER_KEY_LEN>();
        let pcr = cur.next_array::<PCR_DIGEST_LEN>();
        let _ = parsed_vault.unlock_with_recovery_key(&rec_key);
        let _ = parsed_vault.unlock_with_tpm2_pcr(&rec_key, &pcr);
        // Only run Argon2 unlock on deserialized headers if parameters are tiny.
        let safe_argon2 = parsed_vault
            .header()
            .keyslots
            .iter()
            .all(|s| s.kdf_params.memory_kib <= 16 && s.kdf_params.iterations <= 2);
        if safe_argon2 {
            let pass = cur.next_bytes(24);
            let _ = parsed_vault.unlock_with_passphrase(&pass);
        }
        parsed_vault.lock();
    }

    // 2. End-to-end vault lifecycle with tiny Argon2 params (4 KiB, 1 iter).
    let uuid = cur.next_array::<16>();
    let master_key = cur.next_array::<MASTER_KEY_LEN>();
    let passphrase = cur.next_bytes(24);
    let salt0 = cur.next_array::<SALT_LEN>();
    let nonce0 = cur.next_array::<NONCE_LEN>();
    let params = Argon2Params::new(4, 1);

    if let Ok(mut vault) =
        FdeVault::create_with_passphrase(uuid, master_key, &passphrase, params, salt0, nonce0)
    {
        let rec_key = cur.next_array::<MASTER_KEY_LEN>();
        let salt1 = cur.next_array::<SALT_LEN>();
        let nonce1 = cur.next_array::<NONCE_LEN>();
        let _ = vault.add_recovery_key_slot(1, &rec_key, salt1, nonce1);

        let tpm_secret = cur.next_array::<MASTER_KEY_LEN>();
        let pcr_digest = cur.next_array::<PCR_DIGEST_LEN>();
        let salt2 = cur.next_array::<SALT_LEN>();
        let nonce2 = cur.next_array::<NONCE_LEN>();
        let _ = vault.add_tpm2_pcr_slot(2, &tpm_secret, pcr_digest, salt2, nonce2);

        let blob = vault.to_bytes();
        if let Ok(mut reloaded) = FdeVault::from_bytes(&blob) {
            let _ = reloaded.unlock_with_passphrase(&passphrase);
            reloaded.lock();
            let _ = reloaded.unlock_with_recovery_key(&rec_key);
            reloaded.lock();
            let _ = reloaded.unlock_with_tpm2_pcr(&tpm_secret, &pcr_digest);
            let _ = reloaded.revoke_slot(cur.next_u8() % 4);
            let _ = reloaded.active_slot_count();
            reloaded.lock();
        }
    }
}

fn fuzz_mirror_raid(data: &[u8], cur: &mut ByteCursor<'_>) {
    let _ = sha256(data);

    let disk_count = (cur.next_u8() as usize % 3) + 2; // 2..=4 disks
    let disk_ids: Vec<u32> = (1..=(disk_count as u32)).collect();
    let Ok(mut pool) = MirrorPool::new(&disk_ids) else {
        return;
    };

    let ops = (cur.next_u8() as usize % 16) + 1;
    for _ in 0..ops {
        let op = cur.next_u8() % 7;
        let extent_id = (cur.next_u8() % 8) as u64;
        let disk_id = ((cur.next_u8() as u32) % (disk_count as u32)) + 1;
        match op {
            0 => {
                let payload = cur.next_bytes(96);
                let _ = pool.write_extent(extent_id, &payload);
            }
            1 => {
                let _ = pool.read_extent(extent_id);
            }
            2 => {
                let byte_offset = cur.next_u8() as usize;
                let xor_mask = cur.next_u8().max(1);
                let _ = pool.inject_bit_rot(disk_id, extent_id, byte_offset, xor_mask);
            }
            3 => {
                let state = match cur.next_u8() % 3 {
                    0 => DiskState::Online,
                    1 => DiskState::Faulted,
                    _ => DiskState::Degraded,
                };
                let _ = pool.set_disk_state(disk_id, state);
            }
            4 => {
                let _ = pool.scrub();
            }
            5 => {
                let _ = pool.resilver_disk(disk_id);
            }
            _ => {
                let _ = pool.delete_extent(extent_id);
            }
        }
        let _ = pool.pool_health();
    }
}

fn fuzz_uvc_and_isp(data: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. UVC 1.5 packet header parse & encode round-trip.
    if let Ok(hdr) = UvcPacketHeader::parse(data) {
        let encoded = hdr.encode();
        let _ = UvcPacketHeader::parse(&encoded);
    }

    // 2. UVC frame assembler fed slices of raw input.
    let fmt = match cur.next_u8() % 3 {
        0 => UvcPixelFormat::Mjpeg,
        1 => UvcPixelFormat::Yuy2,
        _ => UvcPixelFormat::Nv12,
    };
    let mut asm = UvcFrameAssembler::new(fmt, 4096);
    let mut off = 0usize;
    let mut pkts = 0usize;
    while off < data.len() && pkts < 12 {
        let step = ((cur.next_u8() as usize) % 64).max(1);
        let end = (off + step).min(data.len());
        let _ = asm.push_packet(&data[off..end]);
        off = end;
        pkts += 1;
    }
    let _ = asm.stats();
    asm.reset_frame();

    // 3. YUY2 / NV12 color-space conversion into RGBA8.
    let matrix = if cur.next_bool() {
        ColorMatrix::Bt601
    } else {
        ColorMatrix::Bt709
    };
    let _ = yuv_to_rgba8(cur.next_u8(), cur.next_u8(), cur.next_u8(), matrix);

    let width = ((cur.next_u8() as usize % 8) + 1) * 2; // 2..=16 even
    let height = ((cur.next_u8() as usize % 8) + 1) * 2; // 2..=16 even
    let mut rgba = vec![0u8; width * height * 4];
    let _ = yuy2_to_rgba8(data, width, height, matrix, &mut rgba);
    let _ = nv12_to_rgba8(data, width, height, matrix, &mut rgba);

    // Populate RGBA from input bytes if conversion failed (e.g. short input).
    for (i, b) in rgba.iter_mut().enumerate() {
        *b = data[i % data.len()];
    }

    // 4. Software ISP 3A + Collar privacy shutter pipeline.
    let mut isp = Isp3aController::new(Isp3aConfig::default());
    let shutter = match cur.next_u8() % 3 {
        0 => PrivacyShutterMode::Live,
        1 => PrivacyShutterMode::SolidColor([0x10, 0x10, 0x18, 0xFF]),
        _ => PrivacyShutterMode::BlurredMask {
            block_size: (cur.next_u8() % 8).max(2),
            tint: [0x20, 0x20, 0x30, 0xFF],
            tint_alpha: cur.next_u8(),
        },
    };
    isp.set_privacy_shutter(shutter);
    if cur.next_bool() {
        isp.grant_collar_lease();
    } else {
        isp.revoke_collar_lease();
    }
    let _ = isp.effective_shutter_mode();
    let _ = isp.estimate_exposure(&rgba, width, height);
    let _ = isp.estimate_white_balance(&rgba, width, height);
    let _ = isp.process_rgba8(&mut rgba, width, height);
    let _ = isp.current_white_balance();
    let _ = isp.frames_processed();
    let _ = isp.privacy_frames_emitted();
}

fn fuzz_ipp_and_spool(data: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Direct IPP Everywhere binary message decoding & round-trip.
    if let Ok(msg) = IppMessage::decode(data) {
        let _ = msg.operation();
        let _ = msg.status();
        if let Ok(reencoded) = msg.encode() {
            let _ = IppMessage::decode(&reencoded);
        }
    }

    // 2. mDNS TXT wire & record capability parsing.
    let _ = PrinterCapabilities::from_mdns_txt_wire(data);
    if let Ok(text) = core::str::from_utf8(data) {
        let lines: Vec<&str> = text.lines().take(16).collect();
        let caps = PrinterCapabilities::from_mdns_txt_records(&lines);
        let _ = caps.supports_ipp_everywhere();
        let _ = caps.supports_airprint();
        let _ = PaperSize::from_token(text);
    }

    // 3. IPP request builders encode/decode.
    let uri = format!("ipp://printer.local/{}", cur.next_ascii(12));
    let req_id = (cur.next_u16() as i32) + 1;
    let msgs = [
        build_get_printer_attributes(req_id, &uri, &["printer-state", "media-supported"]),
        build_print_job(req_id + 1, &uri, "job", "application/pdf", cur.next_bytes(32)),
        build_validate_job(req_id + 2, &uri, "job", "application/pdf"),
        build_create_job(req_id + 3, &uri, "job", None),
        build_send_document(req_id + 4, &uri, 1, "image/pwg-raster", true, cur.next_bytes(32)),
        build_get_job_attributes(req_id + 5, &uri, 1),
        build_cancel_job(req_id + 6, &uri, 1),
    ];
    for m in &msgs {
        if let Ok(bytes) = m.encode() {
            let _ = IppMessage::decode(&bytes);
        }
    }

    // 4. PrintSpooler page-range parser and job state machine.
    let range_str = String::from_utf8_lossy(&data[..data.len().min(64)]);
    if let Ok(ranges) = parse_page_ranges(&range_str) {
        let _ = expand_page_ranges(&ranges, Some(64));
    }

    let mut spooler = PrintSpooler::new(RetryPolicy {
        max_retries: (cur.next_u8() % 4) as u32,
        base_backoff_ms: (cur.next_u16() as u64).max(1),
        max_backoff_ms: (cur.next_u16() as u64).max(10),
    })
    .with_max_history(16);

    let mut job_ids: Vec<u64> = Vec::new();
    let ops = (cur.next_u8() as usize % 12) + 1;
    let mut now_ms = cur.next_u32() as u64;
    for _ in 0..ops {
        now_ms = now_ms.saturating_add(cur.next_u16() as u64);
        let op = cur.next_u8() % 7;
        match op {
            0 => {
                let mut opts = PrintOptions::default()
                    .with_duplex(match cur.next_u8() % 3 {
                        0 => DuplexMode::OneSided,
                        1 => DuplexMode::TwoSidedLongEdge,
                        _ => DuplexMode::TwoSidedShortEdge,
                    })
                    .with_color(match cur.next_u8() % 3 {
                        0 => ColorMode::Auto,
                        1 => ColorMode::Color,
                        _ => ColorMode::Monochrome,
                    })
                    .with_media(cur.next_ascii(10))
                    .with_document_format("application/pdf");
                if let Ok(o) = opts.clone().with_copies((cur.next_u8() % 5) as u16) {
                    opts = o;
                }
                let _ = opts.includes_page((cur.next_u8() as u32) + 1);
                if let Ok(id) = spooler.submit(
                    cur.next_ascii(12),
                    &uri,
                    cur.next_u8(),
                    opts,
                    cur.next_bytes(32),
                    now_ms,
                ) {
                    job_ids.push(id);
                }
            }
            1 => {
                let _ = spooler.peek_next_ready(now_ms);
                let _ = spooler.next_ready_job(now_ms);
            }
            2 => {
                if let Some(&id) = job_ids.get(cur.next_u8() as usize % job_ids.len().max(1)) {
                    let _ = spooler.hold_job(id, now_ms);
                }
            }
            3 => {
                if let Some(&id) = job_ids.get(cur.next_u8() as usize % job_ids.len().max(1)) {
                    let _ = spooler.resume_job(id, now_ms);
                }
            }
            4 => {
                if let Some(&id) = job_ids.get(cur.next_u8() as usize % job_ids.len().max(1)) {
                    let failure = match cur.next_u8() % 4 {
                        0 => SpoolFailure::PrinterBusy,
                        1 => SpoolFailure::OutOfPaper,
                        2 => SpoolFailure::PaperJam,
                        _ => SpoolFailure::Fatal(cur.next_ascii(12)),
                    };
                    let _ = spooler.report_failure(id, failure, now_ms);
                }
            }
            5 => {
                if let Some(&id) = job_ids.get(cur.next_u8() as usize % job_ids.len().max(1)) {
                    let _ = spooler.complete_job(id, now_ms);
                }
            }
            _ => {
                if let Some(&id) = job_ids.get(cur.next_u8() as usize % job_ids.len().max(1)) {
                    let _ = spooler.cancel_job(id, "fuzz-cancel", now_ms);
                }
            }
        }
    }
    let _ = spooler.active_jobs().len();
    let _ = spooler.history().len();
    let _ = spooler.audit_log().len();
}

fn fuzz_ctap2_hid(data: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Direct CTAPHID INIT response & CTAP2 CBOR decoders.
    if let Ok(init_resp) = CtapHidInitResponse::from_bytes(data) {
        let _ = init_resp.to_bytes();
        let _ = init_resp.supports_wink();
        let _ = init_resp.supports_cbor();
        let _ = init_resp.supports_msg();
    }
    if let Ok(resp) = decode_ctap2_response(data) {
        let _ = parse_get_info_cbor(resp.cbor_data);
    }
    let _ = parse_get_info_cbor(data);

    // 2. CTAPHID packet reassembly codec fed raw 64-byte HID reports.
    let mut codec = CtapHidCodec::new(500);
    let nonce = cur.next_array::<8>();
    let _ = codec.build_init_request(nonce);
    let cid = cur.next_u32().max(1);
    let _ = codec.bind_cid(cid);
    let mut now_ms = 0u64;
    for chunk in data.chunks(PACKET_SIZE).take(16) {
        let mut pkt = [0u8; PACKET_SIZE];
        pkt[..chunk.len()].copy_from_slice(chunk);
        let _ = codec.feed_packet(&pkt, now_ms);
        now_ms = now_ms.saturating_add(cur.next_u16() as u64 % 600);
        let _ = codec.check_timeout(now_ms);
    }

    // 3. CTAP2 command encoders + fragmentation round-trip into codec.
    let info_cmd = encode_get_info();
    if let Ok(iter) = CtapHidCodec::fragment_message(cid, CtapHidCmd::Cbor, info_cmd.as_slice()) {
        let mut rx = CtapHidCodec::new(500);
        let _ = rx.bind_cid(cid);
        for pkt in iter {
            let _ = rx.feed_packet(&pkt, 10);
        }
    }

    let rp_id = cur.next_ascii(16);
    let rp_name = cur.next_ascii(12);
    let user_id = cur.next_bytes(32);
    let user_name = cur.next_ascii(12);
    let cdh = cur.next_array::<32>();
    let pin_param = cur.next_bytes(16);
    let algs = [-7i64, -257i64];

    let mc = MakeCredentialRequest {
        client_data_hash: cdh,
        rp: RelyingParty {
            id: &rp_id,
            name: Some(&rp_name),
        },
        user: UserEntity {
            id: &user_id,
            name: Some(&user_name),
            display_name: Some(&user_name),
        },
        pub_key_cred_algs: &algs,
        resident_key: cur.next_bool(),
        user_verification: if cur.next_bool() {
            Some(cur.next_bool())
        } else {
            None
        },
        pin_uv_auth_param: if cur.next_bool() {
            Some(&pin_param)
        } else {
            None
        },
        pin_uv_auth_protocol: if cur.next_bool() { Some(2) } else { None },
    };
    let _ = encode_make_credential(&mc);

    let cred_id = cur.next_bytes(32);
    let allow: [&[u8]; 1] = [&cred_id];
    let ga = GetAssertionRequest {
        rp_id: &rp_id,
        client_data_hash: cdh,
        allow_credential_ids: &allow,
        user_presence: Some(cur.next_bool()),
        user_verification: Some(cur.next_bool()),
        pin_uv_auth_param: if cur.next_bool() {
            Some(&pin_param)
        } else {
            None
        },
        pin_uv_auth_protocol: Some(2),
    };
    let _ = encode_get_assertion(&ga);

    let sub = match cur.next_u8() % 6 {
        0 => ClientPinSubCommand::GetPinRetries,
        1 => ClientPinSubCommand::GetKeyAgreement,
        2 => ClientPinSubCommand::SetPin,
        3 => ClientPinSubCommand::ChangePin,
        4 => ClientPinSubCommand::GetPinToken,
        _ => ClientPinSubCommand::GetPinUvAuthTokenUsingPinWithPermissions,
    };
    let cp = ClientPinRequest {
        pin_uv_auth_protocol: (cur.next_u8() % 2) + 1,
        sub_command: sub,
        pin_hash_enc: if cur.next_bool() {
            Some(&pin_param)
        } else {
            None
        },
        permissions: if cur.next_bool() {
            Some(cur.next_u8())
        } else {
            None
        },
        rp_id: if cur.next_bool() { Some(&rp_id) } else { None },
    };
    let _ = encode_client_pin(&cp);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mut cur = ByteCursor::new(data);
    fuzz_fde_vault(data, &mut cur);
    fuzz_mirror_raid(data, &mut cur);
    fuzz_uvc_and_isp(data, &mut cur);
    fuzz_ipp_and_spool(data, &mut cur);
    fuzz_ctap2_hid(data, &mut cur);
});
