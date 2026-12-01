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
