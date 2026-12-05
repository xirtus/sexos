// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! BOOT's fixed service routes: the table makes the grants, and logs the lines, that the
//! kernel's hand-written `init` did.
use sex_pdx::boot_routes::*;
use sex_pdx::boot_routes::Svc::*;

const FULL: Ids = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn log(routes: &[Route], ids: &Ids) -> Vec<String> {
    let mut lines = Vec::new();
    for route in routes {
        match route.ends(ids) {
            Some((to, target)) => route.granted(to, target, &mut |line| lines.push(String::from(line))),
            None => route.absent(ids, &mut |line| lines.push(String::from(line))),
        }
    }
    lines
}

/// What the hand-written grants in the kernel's `init` logged on a full boot before
/// they became this table (master bd160b7b), line for line.
#[test]
fn a_full_boot_logs_what_it_always_did() {
    assert_eq!(log(&EARLY, &FULL), [
        "[bootgraph.cap.grant from=kernel to=1 slot=SLOT_SHELL target=3 ok=1]",
        "[bootgraph.cap.grant from=kernel to=1 slot=SLOT_SILKBAR target=6 ok=1]",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_SHELL_INPUT_READY target=4 ok=1]",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_DISPLAY target=1 ok=1]",
        "[bootgraph.cap.grant] from=kernel to=3 slot=SLOT_DISPLAY target=1 ok=1",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_SHELL target=3 ok=1]",
        "[bootgraph.cap.grant] from=kernel to=3 slot=SLOT_SHELL target=3 ok=1",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_SILKBAR target=6 ok=1 optional=1]",
        "[bootgraph.cap.grant] from=kernel to=3 slot=SLOT_SILKBAR target=6 ok=1 optional=1",
        "[kernel.sexstore.cap] shell=3 store=8",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_SEXSTORE target=8 ok=1 optional=1]",
        "[bootgraph.cap.grant] from=kernel to=3 slot=SLOT_SEXSTORE target=8 ok=1 optional=1",
        "[kernel.sexbell.cap.shell] shell→bell slot=12",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_BELL target=10 ok=1 optional=1]",
        "[bootgraph.cap.grant] from=kernel to=3 slot=SLOT_BELL target=10 ok=1 optional=1",
        "[bootgraph.cap.grant] from=kernel to=3 slot=SLOT_NET target=13 ok=1 optional=1",
        "✓ Phase 25: Capabilities granted to silk-shell",
        "[bootgraph.cap.grant from=kernel to=4 slot=SLOT_INPUT target=input_ring ok=1]",
        "[bootgraph.cap.grant] from=kernel to=4 slot=SLOT_INPUT target=input_ring ok=1",
        "[bootgraph.cap.grant from=kernel to=4 slot=SLOT_SHELL target=3 ok=1]",
        "[bootgraph.cap.grant] from=kernel to=4 slot=SLOT_SHELL target=3 ok=1",
        "✓ Phase 25: Capabilities granted to sexinput",
        "✓ cap.route: sexusb->sexinput slot 9",
        "[bootgraph.cap.grant from=kernel to=5 slot=9 target=4 ok=1 optional=1]",
        "[bootgraph.cap.grant] from=kernel to=5 slot=9 target=4 ok=1 optional=1",
    ]);
    assert_eq!(log(&LATE, &FULL), [
        "✓ SilkBar v8: Capability SLOT_DISPLAY granted",
        "[bootgraph.cap.grant from=kernel to=6 slot=SLOT_DISPLAY target=1 ok=1]",
        "[kernel.sexbell.cap.silkbar] silkbar→bell slot=12",
        "[bootgraph.cap.grant from=kernel to=6 slot=SLOT_BELL target=10 ok=1 optional=1]",
        "✓ Phase 25: Capability SLOT_DISPLAY granted to linen",
        "[bootgraph.cap.grant from=kernel to=7 slot=SLOT_DISPLAY target=1 ok=1]",
        "[kernel.cap.storage.linen] slot=1 target_pd=11",
        "[bootgraph.cap.grant from=kernel to=7 slot=SLOT_STORAGE target=11 ok=1 optional=1]",
        "[kernel.cap.linen.route] shell->linen slot=13",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_LINEN target=7 ok=1 optional=1]",
        "[kernel.cap.quil.route] shell->quil slot=11",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_QUIL target=9 ok=1 optional=1]",
        "✓ Capability SLOT_DISPLAY granted to quil",
        "[bootgraph.cap.grant from=kernel to=9 slot=SLOT_DISPLAY target=1 ok=1]",
        "[kernel.cap.storage.quil] quil->sexfiles slot=1",
        "[bootgraph.cap.grant from=kernel to=9 slot=SLOT_STORAGE target=11 ok=1 optional=1]",
        "[boot.app.route] target=9 slot=6 service=3 runtime_mint=0",
        "[kernel.cap.spindle.route] shell->spindle slot=14",
        "[bootgraph.cap.grant from=kernel to=3 slot=SLOT_SPINDLE target=12 ok=1 optional=1]",
        "[kernel.sexbell.cap] self slot=12",
        "[bootgraph.cap.grant from=kernel to=10 slot=SLOT_SHELL target=3 ok=1 optional=1 reason=notifications]",
        "[bootgraph.cap.grant from=kernel to=10 slot=SLOT_BELL target=10 ok=1 optional=1]",
        "[kernel.cap.display.spindle] spindle->sexdisplay slot=5",
        "[bootgraph.cap.grant from=kernel to=12 slot=SLOT_DISPLAY target=1 ok=1]",
        "[kernel.cap.storage.spindle] spindle->sexfiles slot=1",
        "[bootgraph.cap.grant from=kernel to=12 slot=SLOT_STORAGE target=11 ok=1 optional=1]",
        "[kernel.cap.bell.spindle] spindle->sexbell slot=12",
        "[bootgraph.cap.grant from=kernel to=12 slot=SLOT_BELL target=10 ok=1 optional=1]",
        "[kernel.cap.linen.spindle] spindle->linen slot=13",
        "[bootgraph.cap.grant from=kernel to=12 slot=SLOT_LINEN target=7 ok=1 optional=1]",
        "[kernel.cap.shell.spindle] spindle->silkshell slot=6",
        "[bootgraph.cap.grant from=kernel to=12 slot=SLOT_SHELL target=3 ok=1 optional=1]",
        "[kernel.cap.spindle] storage=true bell=true linen=true shell=true",
        "[kernel.cap.usb_disk] files=11 usb=5 slot=0x3e8",
        "[kernel.cap.block] sexfiles->sexdrive slot=15",
        "[bootgraph.cap.grant from=kernel to=11 slot=SLOT_BLOCK target=2 ok=1 optional=1]",
        "[slot.net.grant.browser.begin] target=kaleidoscope slot=18 pd=15",
        "[slot.net.grant.browser.ok] slot=18 kaleido_pd=15",
    ]);
}

#[test]
fn a_missing_service_leaves_its_routes_out_and_says_so() {
    let mut ids = FULL;
    ids[Store as usize] = 0;
    ids[Usb as usize] = 0;
    let early = log(&EARLY, &ids);
    assert!(early.contains(&String::from("[bootgraph.cap.grant from=kernel to=3 slot=SLOT_SEXSTORE target=0 ok=0 optional=1 reason=absent]")));
    assert!(early.contains(&String::from("[bootgraph.cap.grant from=kernel to=0 slot=9 target=4 ok=0 optional=1 reason=absent]")));
    assert!(!early.iter().any(|line| line.contains("kernel.sexstore.cap") || line.contains("sexusb->sexinput")));
    let late = log(&LATE, &ids);
    assert!(!late.iter().any(|line| line.contains("usb_disk")));
    // Without Display only the shell-ready edge is made, as before.
    ids = FULL;
    ids[Display as usize] = 0;
    let made: Vec<String> = log(&EARLY, &ids).into_iter().filter(|line| !line.contains("ok=0")).collect();
    assert_eq!(made, ["[bootgraph.cap.grant from=kernel to=3 slot=SLOT_SHELL_INPUT_READY target=4 ok=1]"]);
}

#[test]
fn no_route_repeats_a_holder_and_slot() {
    let all: Vec<&Route> = EARLY.iter().chain(LATE.iter()).collect();
    for (at, route) in all.iter().enumerate() {
        assert!(!all[..at].iter().any(|other| other.to == route.to && other.slot == route.slot), "{:?} slot {}", route.to, route.slot);
    }
}
