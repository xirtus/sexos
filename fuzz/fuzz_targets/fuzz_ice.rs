// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_ice::agent::{Agent, Config as AgentConfig};
use sex_ice::rand::Rng;
use sex_ice::stun::{self, Framer, Message};
use sex_ice::turn::{Client as TurnClient, Config as TurnConfig, Transport};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

fn local_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 50000)
}

fn peer_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 20)), 50001)
}

fn turn_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 30)), 3478)
}

fn exercise_stun(data: &[u8]) {
    let _ = stun::is_stun(data);
    let _ = stun::check_fingerprint(data);
    let _ = stun::check_integrity(data, b"fuzz-ice-pwd-1234567890");
    let _ = stun::is_channel_data(data);
    let _ = stun::read_channel_data(data);

    if let Ok(msg) = Message::decode(data) {
        let _ = msg.mapped();
        let _ = msg.error_code();
        let _ = msg.unknown_required();
        let _ = msg.get_str(stun::attr::USERNAME);
        let _ = msg.get_u32(stun::attr::PRIORITY);
        let _ = msg.get_u64(stun::attr::ICE_CONTROLLING);
        let _ = msg.xor_address(stun::attr::XOR_PEER_ADDRESS);
        let _ = msg.xor_address(stun::attr::XOR_RELAYED_ADDRESS);
        let reencoded = msg.encode(Some(b"fuzz-ice-pwd"), true);
        let _ = Message::decode(&reencoded);
    }

    // Stream framer (RFC 4571 / TCP STUN+TURN)
    let mut framer = Framer::default();
    framer.push(data);
    for _ in 0..16 {
        let Some(frame) = framer.next() else { break };
        let _ = Message::decode(&frame);
        let _ = stun::read_channel_data(&frame);
    }
}

fn exercise_turn(data: &[u8]) {
    let cfg_udp = TurnConfig {
        server: turn_addr(),
        username: String::from("user"),
        password: String::from("pass"),
        transport: Transport::Udp,
    };
    let mut client = TurnClient::new(cfg_udp, Rng::new([0x33; 32]));
    client.start(1_000);
    while client.poll_transmit().is_some() {}
    let _ = client.handle(1_050, data);
    client.handle_timeout(2_000);
    while client.poll_transmit().is_some() {}
    while client.poll_event().is_some() {}

    let cfg_tcp = TurnConfig {
        server: turn_addr(),
        username: String::from("user"),
        password: String::from("pass"),
        transport: Transport::Tcp,
    };
    let mut stream_client = TurnClient::new(cfg_tcp, Rng::new([0x44; 32]));
    stream_client.start(1_000);
    while stream_client.poll_transmit().is_some() {}
    let _ = stream_client.handle_stream(1_050, data);
    stream_client.handle_timeout(2_000);
    while stream_client.poll_transmit().is_some() {}
    while stream_client.poll_event().is_some() {}
}

fn exercise_agent(controlling: bool, data: &[u8]) {
    let mut agent = Agent::new(AgentConfig::new(controlling, [0x77; 32]));
    agent.add_host(1_000, local_addr());
    agent.add_stun_server(turn_addr());
    let turn_idx = agent.add_turn_server(TurnConfig {
        server: turn_addr(),
        username: String::from("user"),
        password: String::from("pass"),
        transport: Transport::Tcp,
    });
    agent.set_remote_credentials("remufrag", "remote-password-0123456789");
    agent.start(1_000);
    let _ = agent.add_remote_candidate_line(
        1_010,
        "candidate:1 1 UDP 2122252543 198.51.100.20 50001 typ host",
    );
    if let Ok(s) = core::str::from_utf8(data) {
        if let Some(first_line) = s.lines().next() {
            let _ = agent.add_remote_candidate_line(1_020, first_line);
        }
    }
    while agent.poll_transmit().is_some() {}

    let _ = agent.receive_udp(1_050, local_addr(), peer_addr(), data);
    let _ = agent.receive_udp(1_060, local_addr(), turn_addr(), data);
    let _ = agent.receive_stream(1_070, turn_idx, data);

    if let Some(t) = agent.poll_timeout() {
        agent.handle_timeout(t);
    }
    while agent.poll_transmit().is_some() {}
    while agent.poll_event().is_some() {}
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }
    exercise_stun(data);
    exercise_turn(data);
    exercise_agent(true, data);
    exercise_agent(false, data);
});
