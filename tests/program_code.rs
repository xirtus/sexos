// Code a program seals must not hold an instruction that rewrites its protection keys.
#[path = "../crates/sex-pdx/src/program_code.rs"]
mod program_code;
use program_code::*;
    #[test]
    fn finds_refused_instructions_at_any_offset() {
        assert_eq!(check(&[0x90, 0x0F, 0x01, 0xEF]), Err(1));
        // xrstor [rax] = 0F AE 28; xrstors [rax] = 0F C7 18.
        assert_eq!(check(&[0x0F, 0xAE, 0x28]), Err(0));
        assert_eq!(check(&[0x48, 0x0F, 0xC7, 0x18]), Err(1));
        // Hidden inside an immediate: mov eax, 0xEF010F90.
        assert_eq!(check(&[0xB8, 0x90, 0x0F, 0x01, 0xEF]), Err(2));
    }
    #[test]
    fn allows_ordinary_code() {
        // lfence (0F AE E8), xsave [rax] (0F AE 20), rdpkru (0F 01 EE), cmpxchg16b (0F C7 08), ret.
        assert_eq!(check(&[0x0F, 0xAE, 0xE8, 0x0F, 0xAE, 0x20, 0x0F, 0x01, 0xEE, 0x48, 0x0F, 0xC7, 0x08, 0xC3]), Ok(()));
    }
    #[test]
    fn spans_pieces_and_primed_neighbours() {
        let mut s = Scan::new();
        assert_eq!(s.feed(&[0x90, 0x0F], false), None);
        assert_eq!(s.feed(&[0x01, 0xEF], false), Some(1));
        let mut s = Scan::primed([0x0F, 0x01]);
        assert_eq!(s.feed(&[0xEF], true), Some(-2));
        let mut s = Scan::primed([0x90, 0x90]);
        assert_eq!(s.feed(&[0x0F, 0xAE, 0x28], true), Some(0));
    }
    /// The word skip finds exactly what a byte-at-a-time scan finds, at every split.
    #[test]
    fn word_skip_matches_the_byte_scan() {
        fn slow(code: &[u8]) -> Option<usize> { (0..code.len().saturating_sub(2)).find(|&i| code[i] == 0x0F && refused(code[i + 1], code[i + 2])) }
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
        for round in 0..20_000 {
            let len = (next() % 80) as usize;
            let sparse = round % 2 == 0;
            let code: Vec<u8> = (0..len).map(|_| { let r = next(); match r % if sparse { 64 } else { 6 } { 0 => 0x0F, 1 => [0x01, 0xAE, 0xC7][(r >> 8) as usize % 3], 2 => [0xEF, 0x28, 0x18, 0xE8][(r >> 16) as usize % 4], _ => (r >> 24) as u8 } }).collect();
            assert_eq!(check(&code).err(), slow(&code), "{code:02x?}");
            let cut = if len == 0 { 0 } else { (next() as usize) % len };
            let mut s = Scan::new();
            let got = s.feed(&code[..cut], false).or_else(|| s.feed(&code[cut..], false));
            assert_eq!(got.map(|a| a as usize), slow(&code), "cut {cut} {code:02x?}");
        }
    }

    /// Page-boundary equivalence across 4 KiB pages, 32-byte chunks, and primed boundaries.
    #[test]
    fn swar_exact_across_page_and_word_boundaries() {
        fn slow(code: &[u8]) -> Option<usize> {
            (0..code.len().saturating_sub(2)).find(|&i| code[i] == 0x0F && refused(code[i + 1], code[i + 2]))
        }
        let insns: [[u8; 3]; 3] = [[0x0F, 0x01, 0xEF], [0x0F, 0xAE, 0x28], [0x0F, 0xC7, 0x18]];
        // Test every offset around 8-byte, 32-byte, and 4096-byte page boundaries.
        let mut buf = vec![0x90u8; 8192];
        for &pos in &[0usize, 1, 2, 6, 7, 8, 9, 30, 31, 32, 33, 4094, 4095, 4096, 4097, 8189] {
            for insn in &insns {
                buf.fill(0x90);
                buf[pos..pos + 3].copy_from_slice(insn);
                assert_eq!(check(&buf), Err(pos));
                let mut s = Scan::new();
                let p0 = s.feed(&buf[..4096], false);
                let p1 = p0.or_else(|| s.feed(&buf[4096..], false));
                assert_eq!(p1, Some(pos as i64));
                // Also test Scan::primed on the second page directly.
                if pos >= 4094 {
                    let mut sp = Scan::primed([buf[4094], buf[4095]]);
                    assert_eq!(sp.feed(&buf[4096..], true), Some(pos as i64 - 4096));
                }
            }
        }
        // Test every 0x0F offset 0..8 within an 8-byte word followed by harmless 0x0F sequences.
        for off in 0..8usize {
            let mut b = vec![0x90u8; 96];
            b[32 + off] = 0x0F;
            b[32 + off + 1] = 0x01;
            b[32 + off + 2] = 0xEE; // RDPKRU (allowed)
            b[64 + off] = 0x0F;
            b[64 + off + 1] = 0x01;
            b[64 + off + 2] = 0xEF; // WRPKRU (refused)
            assert_eq!(check(&b).err(), slow(&b));
            assert_eq!(check(&b), Err(64 + off));
        }
    }

    #[test]
    fn swar_throughput_benchmark() {
        fn byte_scan(code: &[u8]) -> Option<usize> {
            let mut h0 = 0u8;
            let mut h1 = 0u8;
            for (idx, &b) in code.iter().enumerate() {
                if idx >= 2 && h0 == 0x0F && refused(h1, b) { return Some(idx - 2); }
                h0 = h1;
                h1 = b;
            }
            None
        }
        // 16 MiB realistic executable image (4096 x 4 KiB pages, ~1% benign 0x0F bytes).
        let mut img = vec![0x90u8; 16 * 1024 * 1024];
        for i in (0..img.len() - 4).step_by(101) {
            img[i] = 0x0F;
            img[i + 1] = 0x1F; // multi-byte NOP
            img[i + 2] = 0x00;
        }
        let t0 = std::time::Instant::now();
        let mut s = Scan::new();
        for page in img.chunks_exact(4096) {
            assert_eq!(s.feed(page, false), None);
        }
        let swar_us = t0.elapsed().as_micros().max(1);

        let t1 = std::time::Instant::now();
        let r = byte_scan(&img);
        assert_eq!(r, None);
        let byte_us = t1.elapsed().as_micros().max(1);
        eprintln!(
            "[bench.program_code] 16MiB swar={}us byte={}us speedup={:.2}x",
            swar_us, byte_us, byte_us as f64 / swar_us as f64
        );
    }
