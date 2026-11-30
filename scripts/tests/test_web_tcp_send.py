"""Exercise the network service's SEND handler with a partially available TCP queue."""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class TcpSend(unittest.TestCase):
    def test_ready_range_uses_available_tcp_queue(self):
        source = (ROOT / "servers/sexnet/src/web.rs").read_text()
        arm = source.split("w::SEND => {", 1)[1].split("w::RECEIVE =>", 1)[0]
        harness = """
mod w {
    pub const REGION_BYTES: usize = 64 * 1024;
    pub const OK: u8 = 0;
    pub const FAILED: u8 = 1;
    pub fn reply(_: u32, status: u8, count: u32) -> (u8, u32) { (status, count) }
}
#[allow(dead_code)]
enum Stage { Ready, Handshake }
struct Tls;
impl Tls {
    fn stage(&self) -> Stage { Stage::Ready }
    fn send(&mut self, bytes: &[u8]) -> usize { bytes.len() }
}
struct Slot { tls: Option<Tls> }
struct Service { slots: [Slot; 1] }
struct Engine { room: usize, received: Vec<u8> }
impl Engine {
    fn open_send(&mut self, _: usize, bytes: &[u8]) -> Result<usize, ()> {
        let n = bytes.len().min(self.room);
        self.received.extend_from_slice(&bytes[..n]);
        Ok(n)
    }
}
impl Service {
    fn send(&mut self, engine: &mut Engine, region: &[u8], value: u64) -> (u8, u32) {
        let i = 0;
        let seq = 1;
""" + arm + """
}
#[test]
fn ready_range_and_backpressure() {
    let mut service = Service { slots: [Slot { tls: None }] };
    let mut engine = Engine { room: 0, received: Vec::new() };
    let data: Vec<u8> = (0..256 * 1024).map(|i| (i % 251) as u8).collect();
    assert_eq!(service.send(&mut engine, &data, w::REGION_BYTES as u64), (w::OK, 0));
    engine.room = 16 * 1024;
    for chunk in 0..16 {
        let offset = chunk * engine.room;
        let buf = &data[offset..];
        let (status, n) = service.send(&mut engine, buf, buf.len() as u64);
        assert_eq!((status, n), (w::OK, 16 * 1024));
    }
    assert_eq!(engine.received, data);
}
"""
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "send.rs"
            path.write_text(harness)
            binary = path.with_suffix("")
            subprocess.run(["rustc", "--test", str(path), "-o", str(binary)], check=True)
            subprocess.run([str(binary)], check=True)
