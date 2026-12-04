use sex_gpu_nv::{display_ramht::*, layout::Range};

#[test]
fn exact_window_binding_and_collision_probe() {
    let mut table = [[0; 2]; SLOTS];
    let surface = Range {
        addr: 0x1_00ff_ff00,
        size: 0x200,
    };
    let plan = |t: &[[u32; 2]; SLOTS]| {
        linear_window_binding(t, 2, 0x33f, 0xc1d00001, 0x2000, surface, 8 << 30)
    };
    let b = plan(&table).unwrap();
    assert_eq!(b.slot, 1023);
    assert_eq!(b.entry, [0x33f, 0x06400001]);
    assert_eq!(b.descriptor, [5, 0x0100ffff, 0, 0x01010000, 0]);
    table[1023] = [1, 1 << 25];
    assert_eq!(plan(&table).unwrap().slot, 0);
    table[17] = b.entry;
    assert!(plan(&table).is_err());
    table.fill([1, 1 << 25]);
    assert!(plan(&table).is_err());
}

#[test]
fn rejects_inexact_extent_and_invalid_instance_layout() {
    let table = [[0; 2]; SLOTS];
    for (addr, size, offset) in [
        (1, 256, 0x2000),
        (0, 257, 0x2000),
        (4096, 256, 0x2000),
        (0, 0, 0x2000),
        (0, 256, 0x1000),
        (0, 256, 0xfff0),
        (0, 256, 0x2010),
    ] {
        assert!(
            linear_window_binding(&table, 0, 1, 1, offset, Range { addr, size }, 4096).is_err()
        );
    }
}

#[test]
fn sync_contexts_are_channel_scoped_and_bound_to_a_separate_page() {
    let img = Range {
        addr: 0x80000,
        size: 0x10000,
    };
    let sync = Range {
        addr: 0x90000,
        size: 4096,
    };
    let p = |i, s, r| fresh_bindings(2, i, s, 0xc1d00001, img, r);
    let b = p(0xc1, 1, sync).unwrap(); // image hashes to slot 1, after core sync
    assert_eq!(b.each_ref().map(|b| b.slot), [1, 2, 193]);
    assert_eq!(
        b.each_ref().map(|b| b.entry),
        [[1, 0x400001], [0xc1, 0x6404001], [1, 0x6408001]]
    );
    assert_eq!(b[0].descriptor, [0x45, 0x900, 0, 0x90f, 0]);
    assert_eq!(b[1].descriptor, [5, 0x800, 0, 0x8ff, 0]);
    assert_eq!(b[2].descriptor, b[0].descriptor);
    assert!(p(1, 1, sync).is_err());
    assert!(p(
        2,
        1,
        Range {
            addr: 0x80000,
            ..sync
        }
    )
    .is_err());
}

#[test]
fn r535_core_sync_binding_matches_first_owner_ramht_layout() {
    let image = Range { addr: 0x2090000, size: 0x7f0000 };
    let sync = Range { addr: 0x2880000, size: 4096 };
    let [core, image_binding, window] =
        fresh_bindings(0, 0xfb00_0000, 0xf000_0000, 1, image, sync).unwrap();
    assert_eq!((core.slot, core.entry), (0x303, [0xf000_0000, 0x0040_0001]));
    assert_eq!(core.descriptor, [0x45, 0x28800, 0, 0x2880f, 0]);
    assert_eq!(image_binding.entry[0], 0xfb00_0000);
    assert_eq!((window.slot, window.entry), (0x343, [0xf000_0000, 0x0240_8001]));
    assert_eq!(window.descriptor, core.descriptor);
}

#[test]
fn fresh_r535_bindings_match_onn_and_lg_first_owner_layout() {
    let image = Range { addr: 0x2090000, size: 0x7f0000 };
    let sync = Range { addr: 0x2880000, size: 4096 };
    let b = fresh_r535_bindings(
        0, 0xfb00_0000, 0xf000_0000, 0xc1d0_0001,
        image, sync, 0x2_0000_0000,
    ).unwrap();
    assert_eq!(b.len(), 19);
    assert_eq!(b.map(|binding| binding.slot), [
        0x303, 0x302, 0x343, 0x342, 0x383, 0x382,
        0x3c3, 0x3c2, 0x203, 0x202, 0x243, 0x242,
        0x283, 0x282, 0x2c3, 0x2c2, 0x103, 0x102, 0x3f3,
    ]);
    assert_eq!((b[0].slot, b[0].entry, b[0].descriptor),
        (0x303, [0xf000_0000, 0x0040_0001], [0x45, 0x28800, 0, 0x2880f, 0]));
    assert_eq!((b[1].slot, b[1].entry, b[1].descriptor),
        (0x302, [0xf000_0001, 0x0040_4001], [0x45, 0, 0, 0x1ff_ffff, 0]));
    for window in 0..8usize {
        let sync_binding = &b[2 + 2 * window];
        let global_binding = &b[3 + 2 * window];
        let user = window as u32 + 1;
        let sync_offset = 0x2040 + window as u32 * 0x40;
        let global_offset = sync_offset + 0x20;
        assert_eq!(sync_binding.entry,
            [0xf000_0000, (user << 25) | (sync_offset << 9) | 1]);
        assert_eq!(global_binding.entry,
            [0xf000_0001, (user << 25) | (global_offset << 9) | 1]);
        assert_eq!(sync_binding.descriptor, b[0].descriptor);
        assert_eq!(global_binding.descriptor, b[1].descriptor);
    }
    let image_start = if cfg!(feature = "diag-r535-zero-base-image") { 0 } else { 0x20900 };
    let image_limit = if cfg!(feature = "diag-r535-full-fb-image") { 0x1ff_ffff } else { 0x287ff };
    assert_eq!((b[18].slot, b[18].entry, b[18].descriptor),
        (0x3f3, [0xfb00_0000, 0x0244_8001], [5, image_start, 0, image_limit, 0]));
    assert!(fresh_r535_bindings(0, 1, 0xf000_0000, 1, image, sync, 0).is_err());
}
