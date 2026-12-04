// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The census on the AMD test machine: ASUS TUF A14 (2026, FA401EA), Ryzen AI Max+ 392
//! with the Radeon 8060S (Strix Halo).
use sex_hwdb::*;

fn id(vendor: u16, device: u16, class: u8, subclass: u8, prog_if: u8) -> Id { Id { vendor, device, class, subclass, prog_if } }

#[test]
fn asus_tuf_a14_parts_are_named_and_owned() {
    let gpu = id(0x1002, 0x1586, 0x03, 0x80, 0);
    assert_eq!(describe(gpu).model, "Radeon 8060S / 8050S (Strix Halo, RDNA 3.5)");
    assert_eq!((describe(gpu).service, describe(gpu).support), (Service::Display, Support::Firmware));
    assert!(advice(gpu).unwrap().contains("firmware framebuffer"));
    let (m, e) = manifest::claim(gpu).expect("the Radeon's display registers are leased to sexdisplay");
    assert_eq!((m.service, e.lease, e.slot), (Service::Display, manifest::Lease::AmdDisplay, 29));

    let wifi = id(0x10ec, 0xc852, 0x02, 0x80, 0);
    assert_eq!((describe(wifi).service, describe(wifi).support), (Service::Net, Support::Planned));
    assert!(advice(wifi).unwrap().contains("RTL8852CE"));

    let acp = describe(id(0x1022, 0x15e2, 0x04, 0x80, 0));
    assert_eq!((acp.service, acp.support), (Service::Bell, Support::Planned));
    assert_eq!(describe(id(0x1022, 0x1587, 0x0c, 0x03, 0x30)).support, Support::Driven);
    assert_eq!(describe(id(0x144d, 0xa80d, 0x01, 0x08, 0x02)).support, Support::Driven);
    assert_eq!(describe(id(0x1022, 0x17f0, 0x11, 0x80, 0)).model, "AMD XDNA 2 NPU");
}
