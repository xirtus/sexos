// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use serde_json::{json, Value};

const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const A: &str = "fax-aaaaaaaaaaaaaaaaaaaa";
const B: &str = "fax-bbbbbbbbbbbbbbbbbbbb";

fn publish(state: &BridgeState, generation: u64) -> mpsc::Receiver<Frame> {
    let (tx, rx) = mpsc::channel();
    state.session_gen.store(generation, Ordering::SeqCst);
    *state.out_tx.lock().unwrap() = Some((generation, tx));
    state.connected.store(true, Ordering::SeqCst);
    rx
}

fn guarded() -> (Arc<BridgeState>, mpsc::Receiver<Frame>) {
    let state = BridgeState::with_fax_key(FaxKey::parse(KEY));
    *state.capability_mode.lock().unwrap() = CapabilityMode::FullControl;
    let rx = publish(&state, 1);
    (state, rx)
}

fn rpc(state: &BridgeState, method: &str, caller: &str, params: Value, key: Option<&str>) -> Value {
    let request = control::request(method, caller, &params.to_string(), key).unwrap();
    serde_json::from_str(&handle_control_request(&request, state)).unwrap()
}

fn reserve(state: &BridgeState, caller: &str, ttl: u64) -> Value {
    rpc(
        state,
        "fax_reserve",
        caller,
        json!({"ttl_ms": ttl}),
        Some(KEY),
    )
}

fn assert_error(reply: &Value, code: &str) {
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], code, "{reply}");
}

fn ack(state: &BridgeState, stream: u32) {
    let calls = state.pending_rpcs.lock().unwrap();
    let call = calls.get(&stream).unwrap();
    call.tx.send(rpc_ok_json(1, "{\"applied\":true}")).unwrap();
}

fn recv(rx: &mpsc::Receiver<Frame>) -> Frame {
    rx.recv_timeout(Duration::from_secs(3)).unwrap()
}

#[test]
fn reservation_uses_only_the_authenticated_top_level_control_envelope() {
    let (state, rx) = guarded();
    assert_eq!(
        rpc(&state, "status", "cli", json!({}), None)["result"]["fax_guarded"],
        true
    );
    assert_error(
        &rpc(&state, "fax_reserve", A, json!({"ttl_ms": 10}), None),
        "fax_auth_required",
    );
    assert_error(&reserve(&state, "codex", 10), "fax_auth_required");
    assert_error(&reserve(&state, A, 45_001), "bad_args");
    for params in [
        "{\"ttl_ms\":1.5}",
        "{\"ttl_ms\":1,\"ttl_ms\":45000}",
        "{\"nested\":{\"ttl_ms\":40000}}",
    ] {
        let request = control::request("fax_reserve", A, params, Some(KEY)).unwrap();
        let reply = serde_json::from_str(&handle_control_request(&request, &state)).unwrap();
        assert_error(&reply, "bad_args");
    }
    let duplicate = format!("{{\"method\":\"fax_reserve\",\"caller\":\"{A}\",\"params\":{{\"ttl_ms\":2}},\"fax_key\":\"{KEY}\",\"fax_key\":\"{KEY}\"}}");
    let bad = serde_json::from_str(&handle_control_request(&duplicate, &state)).unwrap();
    assert_error(&bad, "bad_args");
    assert!(control::request(
        "fax_reserve",
        A,
        &format!("{{}},\"fax_key\":\"{KEY}\""),
        None
    )
    .is_err());
    assert!(
        control::request("status\n", A, "{}", Some(KEY))
            .unwrap()
            .lines()
            .count()
            == 1
    );
    assert_eq!(reserve(&state, A, 45_000)["result"]["caller"], A);
    assert_error(&reserve(&state, B, 45_000), "fax_reservation_busy");

    let mcp = rpc(
        &state,
        "fs_write",
        A,
        json!({"path":"/tmp/x", "local_path":"/does-not-exist"}),
        None,
    );
    assert_error(&mcp, "fax_auth_required");
    let ota = rpc(
        &state,
        "ota_push",
        B,
        json!({"dir":"/does-not-exist"}),
        Some(KEY),
    );
    assert_error(&ota, "fax_reservation_required");
    let nested = rpc(
        &state,
        "exec",
        A,
        json!({"command":"fixture", "fax_key": KEY}),
        None,
    );
    assert_error(&nested, "bad_args");
    assert!(rx.try_recv().is_err());
    assert_error(
        &rpc(&state, "fax_release", B, json!({}), Some(KEY)),
        "fax_reservation_required",
    );
    assert_eq!(
        rpc(&state, "fax_release", A, json!({}), Some(KEY))["result"]["released"],
        true
    );
    assert_eq!(reserve(&state, B, 45_000)["result"]["caller"], B);
    assert!(!state.status_json().contains(KEY));
}

#[test]
fn mutation_stays_exclusive_after_expiry_and_the_owner_can_refresh_while_active() {
    let (state, rx) = guarded();
    assert_eq!(reserve(&state, A, 150)["ok"], true);
    let peer = Arc::clone(&state);
    let job = thread::spawn(move || rpc(&peer, "exec", A, json!({"command":"fixture"}), Some(KEY)));
    let call = recv(&rx);
    assert_eq!(call.kind, FrameKind::RpcRequest);
    assert!(!String::from_utf8_lossy(&call.payload).contains(KEY));
    assert_eq!(
        rpc(&state, "status", "cli", json!({}), None)["result"]["active_lease"],
        format!("{A}:exec")
    );

    thread::sleep(Duration::from_millis(160));
    assert_eq!(
        rpc(&state, "status", "cli", json!({}), None)["result"]["fax_reservation"],
        ""
    );
    assert_error(&reserve(&state, B, 45_000), "fax_reservation_busy");
    assert_eq!(reserve(&state, A, 45_000)["result"]["caller"], A);
    assert_error(
        &rpc(&state, "fax_release", A, json!({}), Some(KEY)),
        "fax_reservation_busy",
    );

    // A read-only RPC can run while the guarded device mutation waits for its reply.
    let peer = Arc::clone(&state);
    let read = thread::spawn(move || rpc(&peer, "sysinfo", "mcp", json!({}), None));
    let observed = recv(&rx);
    assert_eq!(
        json_get_str(core::str::from_utf8(&observed.payload).unwrap(), "method").as_deref(),
        Some("sysinfo")
    );
    ack(&state, observed.stream_id);
    assert_eq!(read.join().unwrap()["ok"], true);
    ack(&state, call.stream_id);
    assert_eq!(job.join().unwrap()["ok"], true);
    assert_eq!(
        rpc(&state, "fax_release", A, json!({}), Some(KEY))["result"]["released"],
        true
    );
    assert_eq!(reserve(&state, B, 45_000)["result"]["caller"], B);
}

#[test]
fn replacement_session_cannot_reuse_the_reservation_or_receive_pending_mutations() {
    let (state, rx) = guarded();
    assert_eq!(reserve(&state, A, 45_000)["ok"], true);
    let peer = Arc::clone(&state);
    let job = thread::spawn(move || rpc(&peer, "exec", A, json!({"command":"fixture"}), Some(KEY)));
    let call = recv(&rx);
    let replacement = publish(&state, 2);
    assert_eq!(
        rpc(&state, "status", "cli", json!({}), None)["result"]["fax_reservation"],
        ""
    );
    assert_error(&reserve(&state, A, 45_000), "fax_session_changed");
    assert_error(&reserve(&state, B, 45_000), "fax_reservation_busy");
    ack(&state, call.stream_id);
    assert_error(&job.join().unwrap(), "fax_session_changed");
    assert!(replacement.try_recv().is_err());

    assert_error(
        &rpc(&state, "exec", A, json!({"command":"fixture"}), Some(KEY)),
        "fax_reservation_required",
    );
    assert_eq!(reserve(&state, B, 45_000)["result"]["caller"], B);
}

#[test]
fn legacy_control_events_strip_credentials_and_device_gates_still_apply() {
    let (state, rx) = guarded();
    assert_eq!(reserve(&state, A, 45_000)["ok"], true);
    assert_error(
        &rpc(
            &state,
            "snapshot_event",
            A,
            json!({"label":"fixture"}),
            None,
        ),
        "fax_auth_required",
    );
    assert!(rx.try_recv().is_err());
    let request = format!("{{\"method\":\"snapshot_event\",\"caller\":\"{A}\",\"fax_key\":\"{KEY}\",\"label\":\"fixture\"}}");
    let reply: Value = serde_json::from_str(&handle_control_request(&request, &state)).unwrap();
    assert_eq!(reply["result"]["sent"], true);
    let snapshot = recv(&rx);
    assert_eq!(snapshot.kind, FrameKind::SnapshotEvent);
    let body = String::from_utf8(snapshot.payload).unwrap();
    assert!(body.contains("fixture"));
    assert!(!body.contains("fax_key"));
    assert!(!body.contains(KEY));
    assert!(!state.snapshots.lock().unwrap()[0].contains(KEY));

    *state.capability_mode.lock().unwrap() = CapabilityMode::Observe;
    assert_error(
        &rpc(&state, "fs_delete", A, json!({"path":"/tmp/x"}), Some(KEY)),
        "capability_denied",
    );
    state.kill_switch_active.store(true, Ordering::SeqCst);
    assert_error(
        &rpc(
            &state,
            "wave_event",
            A,
            json!({"name":"fixture"}),
            Some(KEY),
        ),
        "kill_switch",
    );
    assert_error(
        &rpc(&state, "sysinfo", "mcp", json!({}), None),
        "kill_switch",
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn ota_keeps_one_reservation_while_every_local_release_file_is_staged() {
    let (state, rx) = guarded();
    assert_eq!(reserve(&state, A, 45_000)["ok"], true);
    let path = std::env::temp_dir().join(format!(
        "tether-fax-fixture-{:016x}",
        fnv64(&generate_nonce())
    ));
    std::fs::create_dir(&path).unwrap();
    struct TempFolder(std::path::PathBuf);
    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let folder = TempFolder(path);
    let names = ["sexos-update.txt", "sexos-update.sig", "sexos-boot.img"];
    for name in names {
        std::fs::write(folder.0.join(name), "fixture bytes").unwrap();
    }
    let params = json!({"dir": folder.0, "apply": true});
    let peer = Arc::clone(&state);
    let job = thread::spawn(move || rpc(&peer, "ota_push", A, params, Some(KEY)));
    for name in names {
        let request = recv(&rx);
        assert_eq!(request.kind, FrameKind::RpcRequest);
        let text = core::str::from_utf8(&request.payload).unwrap();
        assert_eq!(json_get_str(text, "method").as_deref(), Some("fs_write"));
        assert_eq!(json_get_str(text, "path").unwrap(), format!("/{name}"));
        assert!(!text.contains(KEY));
        assert_eq!(recv(&rx).kind, FrameKind::RpcStreamChunk);
        assert_eq!(recv(&rx).kind, FrameKind::RpcStreamEnd);
        assert_eq!(
            rpc(&state, "status", "cli", json!({}), None)["result"]["active_lease"],
            format!("{A}:ota_push")
        );
        assert_error(&reserve(&state, B, 45_000), "fax_reservation_busy");
        assert_eq!(reserve(&state, A, 45_000)["result"]["caller"], A);
        ack(&state, request.stream_id);
    }
    let request = recv(&rx);
    let text = core::str::from_utf8(&request.payload).unwrap();
    assert_eq!(json_get_str(text, "method").as_deref(), Some("ota_push"));
    assert!(!text.contains(KEY));
    ack(&state, request.stream_id);
    assert_eq!(job.join().unwrap()["ok"], true);
}

#[test]
fn advertised_session_binding_rejects_reconnect_and_bridge_restart() {
    let (state, _initial) = guarded();
    let status = rpc(&state, "status", "cli", json!({}), None);
    let session = status["result"]["fax_session"].as_str().unwrap();
    assert_eq!(session.len(), 34);
    assert_eq!(
        rpc(
            &state,
            "fax_reserve",
            A,
            json!({"ttl_ms": 45_000, "session": session}),
            Some(KEY)
        )["result"]["caller"],
        A,
    );
    assert_error(
        &rpc(
            &state,
            "fax_reserve",
            A,
            json!({"ttl_ms": 45_000, "session": null}),
            Some(KEY),
        ),
        "bad_args",
    );
    let _next = publish(&state, 2);
    assert_ne!(
        rpc(&state, "status", "cli", json!({}), None)["result"]["fax_session"],
        session
    );
    assert_error(
        &rpc(
            &state,
            "fax_reserve",
            B,
            json!({"ttl_ms": 45_000, "session": session}),
            Some(KEY),
        ),
        "fax_session_changed",
    );

    let (replacement, _writer) = guarded();
    let replacement_session = rpc(&replacement, "status", "cli", json!({}), None);
    assert_ne!(replacement_session["result"]["fax_session"], session);
    assert_error(
        &rpc(
            &replacement,
            "fax_reserve",
            A,
            json!({"ttl_ms": 45_000, "session": session}),
            Some(KEY),
        ),
        "fax_session_changed",
    );
}
