"""A newer viewport seen during a service wait supersedes a raw parked resize."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SDK = ROOT / "crates/sex-app/src"


class WindowResize(unittest.TestCase):
    def test_parked_small_then_large_then_restore(self):
        source = (SDK / "lib.rs").read_text()
        resize = source.split("fn resize(m:", 1)[1].split("\n}", 1)[0]
        defer = source.split("    fn event_while_waiting(", 1)[1].split("\n    }", 1)[0]
        harness = '''
extern crate self as sex_pdx;
const SHELL: u32 = 3;
#[derive(Clone, Copy)]
pub struct PdxMessage { caller_pd: u32, type_id: u64, arg0: u64, arg1: u64, arg2: u64 }
pub mod pixel_region {
    pub fn resize_decode(word:u64, reserved:u64, class:u64) -> Option<(u32,u32)> {
        (reserved == 0 && class == 6).then_some(((word >> 32) as u32, word as u32))
    }
}
mod autofill { pub fn erase_message(_: &mut crate::PdxMessage) {} }
#[path = "MAILBOX"] mod mailbox;
fn resize(m:RESIZE
}
enum Event { Other }
struct Window { size: (usize,usize) }
impl Window {
    fn event(&mut self, _: &PdxMessage) -> Option<Event> { Some(Event::Other) }
    fn event_while_waiting(DEFER
    }
}
fn viewport(w:u64,h:u64) -> PdxMessage {
    PdxMessage { caller_pd:SHELL, type_id:0x202, arg0:(w<<32)|h, arg1:0, arg2:6 }
}
#[test] fn latest_window_size_survives_interleaved_waits() {
    let mut window = Window { size:(0,0) };
    let small = viewport(550,144);
    let large = viewport(1264,730);
    let key = PdxMessage { arg2:1, ..small };
    let other = PdxMessage { caller_pd:11, ..small };
    for (old, new) in [(small,large),(large,small)] {
        mailbox::put(old); // Parked by a previous frame's acknowledgement wait.
        mailbox::put(key);
        mailbox::put(other);
        assert!(window.event_while_waiting(&new).is_none()); // A network call receives the resize.
        assert_eq!(Some(window.size),resize(&new));
        assert_eq!(mailbox::take(|_| true).unwrap().arg2,1);
        assert_eq!(mailbox::take(|_| true).unwrap().caller_pd,11);
        assert_eq!(resize(&mailbox::take(|_| true).unwrap()), Some(window.size));
        assert!(mailbox::take(|_| true).is_none());
    }
}
'''
        harness = harness.replace('MAILBOX', str(SDK / "mailbox.rs"))
        harness = harness.replace('RESIZE', resize).replace('DEFER', defer)
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "resize.rs"
            exe = Path(tmp) / "resize-test"
            src.write_text(harness)
            subprocess.run([shutil.which("rustc"), "--edition=2021", "--test", src, "-o", exe], check=True)
            subprocess.run([exe], check=True)


if __name__ == "__main__":
    unittest.main()
