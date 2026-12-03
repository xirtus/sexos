// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../crates/sex-thunderbolt/src/usb4_tunnel.rs"]
mod usb4_tunnel;

#[allow(dead_code)]
#[path = "../../crates/sex-thunderbolt/src/dp_mst_dock.rs"]
mod dp_mst_dock;

#[allow(dead_code)]
#[path = "../../crates/sex-kms/src/mode.rs"]
mod mode;

#[allow(dead_code)]
#[path = "../../crates/sex-kms/src/edid.rs"]
mod edid;

#[allow(dead_code)]
#[path = "../../crates/sex-kms/src/model.rs"]
mod model;

#[allow(dead_code)]
#[path = "../../crates/sex-kms/src/edid_parser.rs"]
mod edid_parser;

#[allow(dead_code)]
#[path = "../../crates/sex-kms/src/atomic_modeset.rs"]
mod atomic_modeset;

use atomic_modeset::{
    AtomicCommit, ConnectorBinding, CrtcState, GammaLut, HardwareCaps, ModesetError,
    ModesetPlanner, PlaneCaps, PlaneState,
};
use dp_mst_dock::{
    DisplayMode, DpLinkRate, DscCompression, MonitorId, MonitorIdentity, MonitorLayout,
    MstRelativeAddress, MstTopology,
};
use edid_parser::{
    parse_dtd, parse_edid, verify_block_checksum, VrrCapabilities, VrrSource, EDID_BLOCK_SIZE,
    EDID_MAGIC,
};
use mode::Mode;
use model::{Format, PlaneKind, Rect};
use sex_wifi::fast_roam_80211r::{
    derive_ft_ptk, derive_pmk_r0, derive_pmk_r1, parse_ie_list, BssCandidate,
    HotspotBeaconIeBuilder, MobilityDomain, RoamConfig, RoamEngine, WifiBand,
};
use sex_wifi::wpa3_sae::{
    negotiate_akm, AntiCloggingIssuer, ApSecurityOffer, OfferedAkm, PmkidCache, PmkidEntry,
    SaeAuthFrame, SaeCommitPayload, SaeConfirmPayload, SaeStateMachine, SecurityPolicy,
};
use usb4_tunnel::{
    LinkBandwidth, RouterRouteString, SecurityLevel, TunnelId, TunnelKind, Usb4ConnectionManager,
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
}

fn fuzz_wpa3_sae(data: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Direct wire frame and payload decoding.
    if let Ok(frame) = SaeAuthFrame::decode(data) {
        let reencoded = frame.encode();
        let _ = SaeAuthFrame::decode(&reencoded);
        let _ = SaeCommitPayload::decode(&frame.payload);
        let _ = SaeConfirmPayload::decode(&frame.payload);
    }
    if let Ok(commit) = SaeCommitPayload::decode(data) {
        let encoded = commit.encode();
        let _ = SaeCommitPayload::decode(&encoded);
        let _ = commit.canonical_body();
    }
    if let Ok(confirm) = SaeConfirmPayload::decode(data) {
        let encoded = confirm.encode();
        let _ = SaeConfirmPayload::decode(&encoded);
    }

    // 2. Anti-clogging token issuer.
    let secret = cur.next_array::<32>();
    let own_mac = cur.next_array::<6>();
    let peer_mac = cur.next_array::<6>();
    let group = cur.next_u16();
    let issuer = AntiCloggingIssuer::new(secret);
    let token = issuer.issue(&peer_mac, group);
    let _ = issuer.verify(&peer_mac, group, &token);
    let _ = issuer.verify(&peer_mac, group, data);
    let token_req = issuer.build_token_request(&peer_mac, group);
    let _ = SaeAuthFrame::decode(&token_req.encode());

    // 3. PMKID LRU cache operations.
    let cap = (cur.next_u8() as usize) % 16;
    let mut cache = PmkidCache::new(cap);
    let ops = (cur.next_u8() as usize % 8) + 1;
    for _ in 0..ops {
        let op = cur.next_u8() % 5;
        let bssid = cur.next_array::<6>();
        let ssid = cur.next_bytes(32);
        let now_ms = cur.next_u64();
        match op {
            0 => {
                cache.insert(PmkidEntry {
                    bssid,
                    ssid,
                    pmkid: cur.next_array::<16>(),
                    pmk: cur.next_array::<32>(),
                    created_ms: cur.next_u64(),
                    lifetime_ms: cur.next_u64(),
                });
            }
            1 => {
                let _ = cache.lookup(&bssid, &ssid, now_ms);
            }
            2 => {
                let pmkid = cur.next_array::<16>();
                let _ = cache.lookup_by_pmkid(&pmkid, now_ms);
            }
            3 => cache.invalidate_bssid(&bssid),
            _ => cache.prune_expired(now_ms),
        }
    }

    // 4. AKM downgrade protection.
    let all_akms = [
        OfferedAkm::FtSae,
        OfferedAkm::SaeExtKey,
        OfferedAkm::Sae,
        OfferedAkm::Wpa2PskSha256,
        OfferedAkm::Wpa2Psk,
        OfferedAkm::Open,
    ];
    let mask = cur.next_u8();
    let mut offered = Vec::new();
    for (idx, akm) in all_akms.iter().enumerate() {
        if (mask & (1 << idx)) != 0 {
            offered.push(*akm);
        }
    }
    let offer = ApSecurityOffer {
        offered_akms: &offered,
        mfp_capable: cur.next_bool(),
        mfp_required: cur.next_bool(),
        transition_disabled: cur.next_bool(),
    };
    for policy in [
        SecurityPolicy::Wpa3Only,
        SecurityPolicy::Wpa3Transition,
        SecurityPolicy::Wpa2Only,
    ] {
        let _ = negotiate_akm(policy, &offer);
    }

    // 5. SAE state machine (gated on low bit to keep curve ops fast).
    if (cur.next_u8() & 0x03) == 0 {
        let ssid = cur.next_bytes(24);
        let password = cur.next_bytes(24);
        let rand = cur.next_array::<32>();
        let mask_bytes = cur.next_array::<32>();
        if let Ok(mut sm) = SaeStateMachine::new_h2e(
            &ssid,
            &password,
            None,
            &own_mac,
            &peer_mac,
            &rand,
            &mask_bytes,
        ) {
            let _ = sm.state();
            let _ = sm.start_commit();
            let _ = sm.handle_commit(&token_req);
            if let Ok(frame) = SaeAuthFrame::decode(data) {
                let _ = sm.handle_commit(&frame);
                let _ = sm.handle_confirm(&frame);
            }
            let _ = sm.is_accepted();
            let _ = sm.keys();
            let _ = sm.anti_clogging_token();
        }
    }
}

fn fuzz_fast_roam_80211r(data: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Direct IE list and MobilityDomain parsing.
    let _ = parse_ie_list(data);
    let _ = MobilityDomain::decode_body(data);
    if data.len() >= 3 {
        let _ = MobilityDomain::decode_body(&data[..3]);
    }

    // 2. Beacon IE builder round-trip.
    let md = MobilityDomain {
        mdid: cur.next_u16(),
        over_ds: cur.next_bool(),
        resource_req_proto: cur.next_bool(),
    };
    let encoded_md = md.encode_body();
    let _ = MobilityDomain::decode_body(&encoded_md);

    let ssid = cur.next_bytes(34);
    let built = HotspotBeaconIeBuilder::new()
        .with_ssid(&ssid)
        .with_rsn_wpa3(cur.next_bool())
        .with_mobility_domain(md)
        .with_bss_load(cur.next_u16(), cur.next_u8(), cur.next_u16())
        .with_80211k_rrm()
        .with_80211v_btm()
        .build();
    let _ = parse_ie_list(&built);

    // 3. 802.11r key hierarchy derivation.
    let xxkey = cur.next_array::<32>();
    let r0kh = cur.next_bytes(52);
    let s0kh = cur.next_array::<6>();
    let r1kh = cur.next_array::<6>();
    let s1kh = cur.next_array::<6>();
    let snonce = cur.next_array::<32>();
    let anonce = cur.next_array::<32>();
    let bssid = cur.next_array::<6>();
    let sta_addr = cur.next_array::<6>();
    let pmk_r0 = derive_pmk_r0(&xxkey, &ssid, md.mdid, &r0kh, &s0kh);
    let pmk_r1 = derive_pmk_r1(&pmk_r0, &r1kh, &s1kh);
    let _ = derive_ft_ptk(&pmk_r1, &snonce, &anonce, &bssid, &sta_addr);

    // 4. Band-steering RoamEngine evaluation.
    let cfg = RoamConfig {
        min_rssi_dbm: cur.next_u8() as i8,
        emergency_rssi_dbm: cur.next_u8() as i8,
        hysteresis_score: (cur.next_u8() as i8) as i32,
        min_dwell_ms: cur.next_u32() as u64,
        band_bonus_6ghz: (cur.next_u8() as i8) as i32,
        band_bonus_5ghz: (cur.next_u8() as i8) as i32,
        band_bonus_2_4ghz: (cur.next_u8() as i8) as i32,
        ft_same_md_bonus: (cur.next_u8() as i8) as i32,
    };
    let mut engine = RoamEngine::new(cfg);
    let cand_count = (cur.next_u8() as usize % 6) + 1;
    let mut candidates = Vec::with_capacity(cand_count);
    for _ in 0..cand_count {
        let freq = cur.next_u16();
        let band = WifiBand::from_freq_mhz(freq).unwrap_or(match cur.next_u8() % 3 {
            0 => WifiBand::Ghz2_4,
            1 => WifiBand::Ghz5,
            _ => WifiBand::Ghz6,
        });
        let _ = band.max_channel_width_mhz();
        let cand = BssCandidate {
            bssid: cur.next_array::<6>(),
            ssid: cur.next_bytes(16),
            band,
            channel: cur.next_u8(),
            freq_mhz: freq,
            rssi_dbm: cur.next_u8() as i8,
            noise_floor_dbm: cur.next_u8() as i8,
            channel_width_mhz: cur.next_u16(),
            bss_load_pct: cur.next_u8(),
            ft_mobility_domain: if cur.next_bool() {
                Some(cur.next_u16())
            } else {
                None
            },
            supports_80211k: cur.next_bool(),
            supports_80211v: cur.next_bool(),
            btm_preference: if cur.next_bool() {
                Some(cur.next_u8())
            } else {
                None
            },
        };
        let _ = cand.snr_db();
        let _ = cand.effective_width_mhz();
        let _ = engine.score_candidate(&cand, Some(md.mdid));
        candidates.push(cand);
    }
    if cur.next_bool() {
        engine.set_associated(candidates[0].bssid, cur.next_u64());
        let _ = engine.evaluate(Some(&candidates[0]), &candidates, cur.next_u64());
    } else {
        let _ = engine.evaluate(None, &candidates, cur.next_u64());
    }
}

fn fuzz_usb4_tunnel(cur: &mut ByteCursor<'_>) {
    let sec = match cur.next_u8() % 3 {
        0 => SecurityLevel::UserApproval,
        1 => SecurityLevel::SecureConnect,
        _ => SecurityLevel::DpOnly,
    };
    let bw = if cur.next_bool() {
        LinkBandwidth::Gbps40
    } else {
        LinkBandwidth::Gbps80
    };
    let mut cm = Usb4ConnectionManager::new(sec, bw);

    let mut routes = vec![RouterRouteString::root()];
    let mut tunnels: Vec<TunnelId> = Vec::new();
    let ops = (cur.next_u8() as usize % 20) + 1;

    for _ in 0..ops {
        let op = cur.next_u8() % 8;
        match op {
            0 => {
                // Route string helpers and attach_router.
                let raw = cur.next_u64();
                let r_raw = RouterRouteString::from_raw(raw);
                let _ = r_raw.depth();
                let _ = r_raw.parent();
                let port_count = cur.next_u8() as usize % 8;
                let ports: Vec<u8> = (0..port_count).map(|_| cur.next_u8()).collect();
                if let Ok(route) = RouterRouteString::from_ports(&ports) {
                    let _ = route.is_self_or_descendant_of(RouterRouteString::root());
                    let uuid = cur.next_array::<16>();
                    if cm
                        .attach_router(route, cur.next_u16(), cur.next_u16(), uuid)
                        .is_ok()
                    {
                        routes.push(route);
                    }
                }
                let base = routes[cur.next_u8() as usize % routes.len()];
                if let Ok(child) = base.child(cur.next_u8()) {
                    let uuid = cur.next_array::<16>();
                    if cm
                        .attach_router(child, cur.next_u16(), cur.next_u16(), uuid)
                        .is_ok()
                    {
                        routes.push(child);
                    }
                }
            }
            1 => {
                cm.set_screen_locked(cur.next_bool());
            }
            2 => {
                let route = routes[cur.next_u8() as usize % routes.len()];
                let _ = cm.approve_router_dma(route);
            }
            3 => {
                let route = routes[cur.next_u8() as usize % routes.len()];
                let key = cur.next_array::<32>();
                if let Some(info) = cm.router(route) {
                    let uuid = info.uuid;
                    if cur.next_bool() {
                        cm.register_trusted_key(uuid, key);
                    }
                }
                let _ = cm.verify_secure_connect_key(route, &key);
            }
            4 => {
                let route = routes[cur.next_u8() as usize % routes.len()];
                let kind = match cur.next_u8() % 4 {
                    0 => TunnelKind::Pcie,
                    1 => TunnelKind::Usb3,
                    2 => TunnelKind::DisplayPort,
                    _ => TunnelKind::HostToHost,
                };
                let mbps = cur.next_u32() % 100_000;
                if let Ok(t) = cm.open_tunnel(route, kind, mbps) {
                    tunnels.push(t.id);
                }
            }
            5 => {
                let tid = if !tunnels.is_empty() && cur.next_bool() {
                    let idx = cur.next_u8() as usize % tunnels.len();
                    tunnels.swap_remove(idx)
                } else {
                    TunnelId(cur.next_u32())
                };
                let _ = cm.close_tunnel(tid);
            }
            6 => {
                let route = routes[cur.next_u8() as usize % routes.len()];
                let _ = cm.hot_unplug(route);
            }
            _ => {
                let _ = cm.bandwidth_by_kind(TunnelKind::DisplayPort);
                let _ = cm.active_tunnel_count();
                let _ = cm.attached_router_count();
                let _ = cm.allocated_hop_id_count();
            }
        }
        assert_eq!(
            cm.allocated_bandwidth_mbps()
                .saturating_add(cm.available_bandwidth_mbps()),
            cm.total_bandwidth_mbps()
        );
    }
}

fn pick_dp_link_rate(b: u8) -> DpLinkRate {
    match b % 7 {
        0 => DpLinkRate::Rbr,
        1 => DpLinkRate::Hbr,
        2 => DpLinkRate::Hbr2,
        3 => DpLinkRate::Hbr3,
        4 => DpLinkRate::Uhbr10,
        5 => DpLinkRate::Uhbr13_5,
        _ => DpLinkRate::Uhbr20,
    }
}

fn pick_dsc(cur: &mut ByteCursor<'_>) -> DscCompression {
    match cur.next_u8() % 4 {
        0 => DscCompression::None,
        1 => DscCompression::Ratio2x,
        2 => DscCompression::Ratio3x,
        _ => DscCompression::TargetBppX16(cur.next_u16()),
    }
}

fn fuzz_dp_mst_dock(cur: &mut ByteCursor<'_>) {
    let rate = pick_dp_link_rate(cur.next_u8());
    let raw_lanes = cur.next_u8();
    let _ = MstTopology::new(rate, raw_lanes);

    let lanes = match raw_lanes % 3 {
        0 => 1,
        1 => 2,
        _ => 4,
    };
    let Ok(mut topo) = MstTopology::new(rate, lanes) else {
        return;
    };

    let mut ids: Vec<MonitorId> = Vec::new();
    let ops = (cur.next_u8() as usize % 16) + 1;
    for _ in 0..ops {
        let op = cur.next_u8() % 6;
        match op {
            0 | 1 => {
                let identity = MonitorIdentity {
                    edid_manufacturer: cur.next_u16(),
                    edid_product: cur.next_u16(),
                    serial_number: cur.next_u32(),
                };
                let hop_len = (cur.next_u8() as usize % 4) + 1;
                let hops: Vec<u8> = (0..hop_len).map(|_| cur.next_u8() % 8).collect();
                let addr = MstRelativeAddress::new(&hops);
                let _ = addr.depth();
                let mode = match cur.next_u8() % 4 {
                    0 => DisplayMode::UHD_4K_120HZ_8BPC,
                    1 => DisplayMode::UHD_4K_120HZ_10BPC,
                    2 => DisplayMode::UHD_4K_60HZ_8BPC,
                    _ => DisplayMode {
                        width: cur.next_u16() as u32,
                        height: cur.next_u16() as u32,
                        refresh_hz: (cur.next_u8() as u32).saturating_mul(2),
                        bpc: cur.next_u8() % 16,
                    },
                };
                let dsc = pick_dsc(cur);
                let _ = mode.required_mbps(dsc);
                let _ = topo.required_vc_slots(mode, dsc);
                if let Ok(mon) = topo.attach_monitor(identity, addr, mode, dsc) {
                    ids.push(mon.id);
                }
            }
            2 => {
                let id = if !ids.is_empty() && cur.next_bool() {
                    ids[cur.next_u8() as usize % ids.len()]
                } else {
                    MonitorId(cur.next_u32())
                };
                let layout = MonitorLayout {
                    x: cur.next_u16() as i16 as i32,
                    y: cur.next_u16() as i16 as i32,
                    primary: cur.next_bool(),
                    rotation_deg: cur.next_u16(),
                };
                let _ = topo.set_monitor_layout(id, layout);
            }
            3 => {
                let id = if !ids.is_empty() && cur.next_bool() {
                    ids.swap_remove(cur.next_u8() as usize % ids.len())
                } else {
                    MonitorId(cur.next_u32())
                };
                let _ = topo.detach_monitor(id);
            }
            4 => {
                let _ = topo.disconnect_dock();
            }
            _ => {
                let _ = topo.reconnect_dock(pick_dp_link_rate(cur.next_u8()), cur.next_u8() % 6);
            }
        }
        let vc = topo.vc_table();
        assert_eq!(vc.used_slots() + vc.free_slots(), 64);
    }
}

fn repair_edid_checksum(block: &mut [u8]) {
    if block.len() == EDID_BLOCK_SIZE {
        let sum: u8 = block[..127]
            .iter()
            .fold(0u8, |acc, &b| acc.wrapping_add(b));
        block[127] = 0u8.wrapping_sub(sum);
    }
}

fn fuzz_edid_and_modeset(data: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Direct raw EDID & DTD parsing.
    let _ = verify_block_checksum(data);
    let _ = parse_dtd(data);
    let mut parsed_modes: Vec<Mode> = Vec::new();
    let mut parsed_vrr: Option<VrrCapabilities> = None;

    if let Ok(info) = parse_edid(data) {
        let _ = info.manufacturer_str();
        let _ = info.physical_dpi();
        if let Some(pref) = info.preferred_timing() {
            let _ = pref.refresh_mhz();
            let _ = pref.refresh_hz();
            parsed_modes.push(pref.to_mode());
        }
        if let Some(hdr) = &info.hdr_metadata {
            let _ = hdr.supports_hdr10();
            let _ = hdr.supports_hdr();
            let _ = hdr.max_luminance_nits();
            let _ = hdr.max_frame_avg_nits();
        }
        if let Some(vrr) = info.vrr {
            let _ = vrr.contains(cur.next_u16());
            let _ = vrr.supports_lfc();
            parsed_vrr = Some(vrr);
        }
    }

    // 2. Checksum-repaired 1-block or 2-block EDID to penetrate deep into CTA-861 parsing.
    if data.len() >= EDID_BLOCK_SIZE {
        let blocks = if data.len() >= EDID_BLOCK_SIZE * 2 {
            2
        } else {
            1
        };
        let mut buf = data[..blocks * EDID_BLOCK_SIZE].to_vec();
        buf[..8].copy_from_slice(&EDID_MAGIC);
        buf[126] = (blocks - 1) as u8;
        repair_edid_checksum(&mut buf[..EDID_BLOCK_SIZE]);
        if blocks == 2 {
            repair_edid_checksum(&mut buf[EDID_BLOCK_SIZE..EDID_BLOCK_SIZE * 2]);
        }
        if let Ok(info) = parse_edid(&buf) {
            let _ = info.manufacturer_str();
            let _ = info.physical_dpi();
            if let Some(pref) = info.preferred_timing() {
                parsed_modes.push(pref.to_mode());
            }
            if parsed_vrr.is_none() {
                parsed_vrr = info.vrr;
            }
        }
    }

    // 3. Atomic KMS ModesetPlanner.
    let crtc_count = ((cur.next_u8() % 3) + 1) as u32;
    let mut plane_caps = Vec::new();
    for id in 0..(crtc_count * 2) {
        let kind = match id % 3 {
            0 => PlaneKind::Primary,
            1 => PlaneKind::Overlay,
            _ => PlaneKind::Cursor,
        };
        plane_caps.push(PlaneCaps {
            id,
            kind,
            possible_crtcs: (1u32 << crtc_count) - 1,
            supported_formats: 0x3F,
            max_width: 7680,
            max_height: 4320,
            supports_scaling: cur.next_bool(),
            zpos_min: 0,
            zpos_max: 8,
        });
    }
    let caps = HardwareCaps {
        crtc_count,
        max_total_pixel_clock_khz: (cur.next_u32() % 2_000_000),
        gamma_lut_size: match cur.next_u8() % 3 {
            0 => 0,
            1 => 16,
            _ => 256,
        },
        planes: plane_caps,
    };

    let fallback_mode = Mode::new(
        148_500,
        [1920, 2008, 2052, 2200],
        [1080, 1084, 1089, 1125],
        0,
    );
    if parsed_modes.is_empty() {
        parsed_modes.push(fallback_mode);
    }

    let mut connectors = Vec::new();
    for cid in 0..2u32 {
        connectors.push(ConnectorBinding {
            connector_id: cid,
            crtc_id: None,
            connected: cur.next_bool() || cid == 0,
            possible_crtcs: (1u32 << crtc_count) - 1,
            max_pixel_clock_khz: cur.next_u32() % 1_200_000,
            vrr: parsed_vrr.or_else(|| {
                if cur.next_bool() {
                    Some(VrrCapabilities {
                        min_hz: 48,
                        max_hz: 144,
                        source: VrrSource::AdaptiveSyncRange,
                        cinema_vrr: false,
                        m_delta: false,
                    })
                } else {
                    None
                }
            }),
            supported_modes: parsed_modes.clone(),
            any_mode: cur.next_bool(),
        });
    }

    let mut planner = ModesetPlanner::new(caps, connectors.clone());
    let commits = (cur.next_u8() as usize % 4) + 1;
    for _ in 0..commits {
        let mut commit = AtomicCommit::new()
            .with_allow_modeset(cur.next_bool())
            .with_test_only(cur.next_bool());

        let crtc_id = (cur.next_u8() as u32) % (crtc_count + 1);
        let active = cur.next_bool();
        let lut = if cur.next_bool() {
            Some(GammaLut::identity(match cur.next_u8() % 3 {
                0 => 0,
                1 => 16,
                _ => 256,
            }))
        } else {
            None
        };
        let mode = if active {
            Some(parsed_modes[cur.next_u8() as usize % parsed_modes.len()])
        } else {
            None
        };
        commit = commit.add_crtc(CrtcState {
            id: crtc_id,
            active,
            mode,
            vrr_enabled: cur.next_bool(),
            gamma_lut: lut,
            max_pixel_clock_khz: cur.next_u32() % 1_200_000,
        });

        let plane_id = (cur.next_u8() as u32) % (crtc_count * 2 + 1);
        let mut plane = PlaneState::disabled(plane_id, PlaneKind::Primary);
        if cur.next_bool() {
            plane.crtc_id = Some(crtc_id);
            plane.fb_id = Some((cur.next_u8() as u32) + 1);
            plane.format = match cur.next_u8() % 6 {
                0 => Format::Xrgb8888,
                1 => Format::Argb8888,
                2 => Format::Xbgr8888,
                3 => Format::Rgb565,
                4 => Format::Nv12,
                _ => Format::Xrgb2101010,
            };
            plane.fb_width = (cur.next_u16() as u32).max(1);
            plane.fb_height = (cur.next_u16() as u32).max(1);
            plane.src = Rect::new(0, 0, plane.fb_width, plane.fb_height);
            plane.dst = Rect::new(
                cur.next_u8() as i32,
                cur.next_u8() as i32,
                (cur.next_u16() as u32).max(1),
                (cur.next_u16() as u32).max(1),
            );
            plane.zpos = cur.next_u8() as u16;
        }
        commit = commit.add_plane(plane);

        if let Some(mut conn) = connectors.first().cloned() {
            conn.crtc_id = if active { Some(crtc_id) } else { None };
            commit = commit.add_connector(conn);
        }

        let _ = planner.validate(&commit);
        if cur.next_bool() {
            let _ = planner.commit(&commit);
        } else {
            let fail_apply = cur.next_bool();
            let _ = planner.commit_with_apply(&commit, |_| {
                if fail_apply {
                    Err(ModesetError::HardwareApplyFailed)
                } else {
                    Ok(())
                }
            });
        }
    }
    let _ = planner.generation();
    let _ = planner.crtcs().len();
    let _ = planner.planes().len();
    let _ = planner.connectors().len();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mut cur = ByteCursor::new(data);
    fuzz_wpa3_sae(data, &mut cur);
    fuzz_fast_roam_80211r(data, &mut cur);
    fuzz_usb4_tunnel(&mut cur);
    fuzz_dp_mst_dock(&mut cur);
    fuzz_edid_and_modeset(data, &mut cur);
});
