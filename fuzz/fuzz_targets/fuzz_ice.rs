// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use libfuzzer_sys::fuzz_target;
use sex_ice::agent::{Agent, Config as AgentConfig};
use sex_ice::rand::Rng;
use sex_ice::stun::{self, Framer, Message};
use sex_ice::turn::{self, Client as TurnClient, Transport};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    // 1. STUN message decoding, integrity/fingerprint validation, and ChannelData.
    let _ = stun::is_stun(data);
    let _ = stun::check_fingerprint(data);
    let _ = stun::check_integrity(data, b"fuzz-ice-password");
    let _ = stun::is_channel_data(data);
    let _ = stun::read_channel_data(data);

    if let Ok(msg) = Message::decode(data) {
        let _ = msg.mapped();
        let _ = msg.error_code();
        let _ = msg.unknown_required();
        let _ = msg.encode(Some(b"fuzz-ice-password"), true);
    }

    // 2. TCP/TLS STUN/TURN stream framer.
    let mut framer = Framer::default();
    for chunk in data.chunks(19).take(32) {
        framer.push(chunk);
        while let Some(frame) = framer.next() {
            let _ = Message::decode(&frame);
        }
    }

    // 3. ICE Agent UDP receive + trickle candidate parsing.
    let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 5000);
    let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2)), 5001);
    let mut agent = Agent::new(AgentConfig::new(data[0] & 1 == 0, [0x42; 32]));
    agent.add_host(1000, local);
    agent.start(1000);
    if let Ok(s) = core::str::from_utf8(data) {
        for line in s.lines().take(8) {
            let _ = agent.add_remote_candidate_line(1010, line);
        }
    }
    let _ = agent.receive_udp(1020, local, peer, data);
    agent.handle_timeout(2000);

    // 4. TURN client datagram and stream parsing.
    let turn_cfg = turn::Config {
        server: peer,
        username: "user".into(),
        password: "password".into(),
        transport: Transport::Udp,
    };
    let mut turn_client = TurnClient::new(turn_cfg, Rng::new([0x24; 32]));
    turn_client.start(1000);
    let _ = turn_client.handle(1010, data);
    let _ = turn_client.handle_stream(1020, data);
    turn_client.handle_timeout(2000);
});
