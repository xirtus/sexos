// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! MediaTek Wi-Fi cards (MT7921/MT7922/MT7925 family) are named, owned by the
//! network service, and tell the person what works today.
use sex_hwdb::*;

fn wifi(vendor: u16, device: u16) -> Id { Id { vendor, device, class: 0x02, subclass: 0x80, prog_if: 0 } }

#[test]
fn mediatek_wifi_cards_are_named_and_advised() {
    for (v, d, model) in [(0x14c3, 0x7961, "MediaTek MT7921 Wi-Fi 6"), (0x14c3, 0x0616, "MediaTek MT7922 (AMD RZ616) Wi-Fi 6E"),
                          (0x0b48, 0x7922, "MediaTek MT7922 Wi-Fi 6E"), (0x14c3, 0x7925, "MediaTek MT7925 Wi-Fi 7")] {
        let dev = describe(wifi(v, d));
        assert_eq!((dev.model, dev.service, dev.support), (model, Service::Net, Support::InProgress));
        assert!(advice(wifi(v, d)).unwrap().contains("MediaTek Wi-Fi driver"));
    }
    assert_eq!(describe(wifi(0x14c3, 0x7927)).support, Support::Planned);
    // The Realtek in the TUF A14 keeps its own advice.
    assert!(advice(wifi(0x10ec, 0xc852)).unwrap().contains("RTL8852CE"));
}
