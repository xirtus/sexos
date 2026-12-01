// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::{copy_dma::{Page, SmokeDma, Verification, COPY_BYTES}, Dma, Error};

#[repr(align(4096))]
struct Arena([u8; 9 * 4096]);

#[test]
fn splits_the_pool_and_verifies_a_fenced_copy_with_guards() {
    let mut arena = Arena([0xcc; 9 * 4096]);
    let bus = 0x5000_0000;
    let window = 0x40_0000;
    let (mut copy, rest) = SmokeDma::reserve(Dma::new(&mut arena.0, bus), 0x1400, window).unwrap();
    assert_eq!(copy.method_range(), bus + 0x5000..bus + 0x6400);
    assert_eq!((rest.bus, rest.len()), (bus + 0x7000, 8192));
    assert_eq!(rest.cpu[0], 0xcc);
    let (source, destination, completion) = copy.transfer_addresses();
    let maps = copy.mappings();
    assert_eq!((source, destination, completion), (window + 64, window + 0x1040, window + 0x2000));
    assert_eq!(maps[4].page, bus + 0x4000);
    assert_eq!(unsafe { copy.verify(1) }, Verification::Pending);

    let mut data = [0; COPY_BYTES];
    data.copy_from_slice(&unsafe { copy.page_mut(Page::Source) }[64..128]);
    (unsafe { copy.page_mut(Page::Fence) })[..4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(unsafe { copy.verify(1) }, Verification::DataMismatch);
    (unsafe { copy.page_mut(Page::Destination) })[64..128].copy_from_slice(&data);
    assert_eq!(unsafe { copy.verify(2) }, Verification::Pending);
    assert_eq!(unsafe { copy.verify(1) }, Verification::Complete);
    (unsafe { copy.page_mut(Page::Destination) })[128] = 0xcc;
    assert_eq!(unsafe { copy.verify(1) }, Verification::GuardChanged);
}

#[test]
fn rejects_unrepresentable_or_insufficient_backing_without_writes() {
    let mut arena = Arena([0xcc; 9 * 4096]);
    for (bus, method, window) in [
        (0, 4096, 0x20_0000), (0x1001, 4096, 0x20_0000), (1 << 47, 4096, 0x20_0000),
        (0x1000, 0, 0x20_0000), (0x1000, 4096, 1 << 40), (0x1000, 4096, 0x20_1000),
    ] {
        assert!(SmokeDma::reserve(Dma::new(&mut arena.0, bus), method, window).is_err());
    }
    assert!(matches!(
        SmokeDma::reserve(Dma::new(&mut arena.0[..4096], 0x1000), 4096, 0x40_0000),
        Err(Error::BufferTooSmall { need: 24576, have: 4096 }),
    ));
    assert!(arena.0.iter().all(|&byte| byte == 0xcc));
}
