// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust RFC 1951 DEFLATE (raw compress + decompress) and RFC 1952 GZIP
//! (`std` only, zero external crates, zero C dependencies).
//!
//! Used by:
//! - `firmware.rs` (`SEXWIFW2` raw DEFLATE firmware compression)
//! - `limine_bios.rs` (`patch_limine_bios` gzip stage2 inflate + deflate)

use crate::crc32::crc32;

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

// ── Inflate (Decompression) ─────────────────────────────────────────────────

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u64,
    bits_in_buf: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bits_in_buf: 0,
        }
    }

    #[inline]
    fn fill(&mut self, need: u32) -> Result<(), String> {
        while self.bits_in_buf < need {
            if self.byte_pos >= self.data.len() {
                return Err("unexpected EOF in DEFLATE stream".to_string());
            }
            self.bit_buf |= (self.data[self.byte_pos] as u64) << self.bits_in_buf;
            self.byte_pos += 1;
            self.bits_in_buf += 8;
        }
        Ok(())
    }

    #[inline]
    fn read_bits(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.fill(n)?;
        let val = (self.bit_buf & ((1u64 << n) - 1)) as u32;
        self.bit_buf >>= n;
        self.bits_in_buf -= n;
        Ok(val)
    }

    fn align_to_byte(&mut self) {
        let drop_bits = self.bits_in_buf % 8;
        self.bit_buf >>= drop_bits;
        self.bits_in_buf -= drop_bits;
    }

    fn read_aligned_bytes(&mut self, count: usize) -> Result<&'a [u8], String> {
        self.align_to_byte();
        let buffered_bytes = (self.bits_in_buf / 8) as usize;
        let stream_pos = self.byte_pos - buffered_bytes;
        self.bit_buf = 0;
        self.bits_in_buf = 0;
        let end = stream_pos
            .checked_add(count)
            .ok_or_else(|| "DEFLATE stored length overflow".to_string())?;
        if end > self.data.len() {
            return Err("unexpected EOF in stored DEFLATE block".to_string());
        }
        self.byte_pos = end;
        Ok(&self.data[stream_pos..end])
    }

    fn consumed_bytes(&self) -> usize {
        self.byte_pos - (self.bits_in_buf as usize / 8)
    }
}

struct HuffDecoder {
    counts: [u16; 16],
    symbols: Vec<u16>,
    max_bits: u32,
}

impl HuffDecoder {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        let mut max_bits = 0u32;
        for &len in lengths {
            if len > 15 {
                return Err("Huffman code length > 15".to_string());
            }
            if len > 0 {
                counts[len as usize] += 1;
                if (len as u32) > max_bits {
                    max_bits = len as u32;
                }
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..=15 {
            offsets[bits] = total;
            total = total.saturating_add(counts[bits]);
        }
        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize] as usize;
                offsets[len as usize] += 1;
                symbols[idx] = sym as u16;
            }
        }
        Ok(Self {
            counts,
            symbols,
            max_bits,
        })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, String> {
        if self.max_bits == 0 {
            return Err("empty Huffman tree decoded".to_string());
        }
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=self.max_bits {
            code |= br.read_bits(1)? as i32;
            let count = self.counts[len as usize] as i32;
            if code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code in DEFLATE stream".to_string())
    }
}

/// Decompress a raw RFC 1951 DEFLATE stream at the start of `data`, returning
/// `(inflated_bytes, consumed_input_bytes)`.
pub fn inflate_raw_prefix(data: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut br = BitReader::new(data);
    let mut out = Vec::new();
    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                let hdr = br.read_aligned_bytes(4)?;
                let len = u16::from_le_bytes([hdr[0], hdr[1]]);
                let nlen = u16::from_le_bytes([hdr[2], hdr[3]]);
                if len != !nlen {
                    return Err("corrupt stored DEFLATE block length".to_string());
                }
                let payload = br.read_aligned_bytes(len as usize)?;
                out.extend_from_slice(payload);
            }
            1 | 2 => {
                let (lit_dec, dist_dec) = if btype == 1 {
                    let mut lit_lens = [0u8; 288];
                    lit_lens[0..=143].fill(8);
                    lit_lens[144..=255].fill(9);
                    lit_lens[256..=279].fill(7);
                    lit_lens[280..=287].fill(8);
                    let dist_lens = [5u8; 32];
                    (
                        HuffDecoder::from_lengths(&lit_lens)?,
                        HuffDecoder::from_lengths(&dist_lens)?,
                    )
                } else {
                    let hlit = br.read_bits(5)? as usize + 257;
                    let hdist = br.read_bits(5)? as usize + 1;
                    let hclen = br.read_bits(4)? as usize + 4;
                    let mut cl_lens = [0u8; 19];
                    for i in 0..hclen {
                        cl_lens[CL_ORDER[i]] = br.read_bits(3)? as u8;
                    }
                    let cl_dec = HuffDecoder::from_lengths(&cl_lens)?;
                    let mut lens = Vec::with_capacity(hlit + hdist);
                    while lens.len() < hlit + hdist {
                        let sym = cl_dec.decode(&mut br)?;
                        match sym {
                            0..=15 => lens.push(sym as u8),
                            16 => {
                                let prev = *lens
                                    .last()
                                    .ok_or_else(|| "code length 16 at start".to_string())?;
                                let rep = br.read_bits(2)? as usize + 3;
                                for _ in 0..rep {
                                    lens.push(prev);
                                }
                            }
                            17 => {
                                let rep = br.read_bits(3)? as usize + 3;
                                lens.resize(lens.len() + rep, 0);
                            }
                            18 => {
                                let rep = br.read_bits(7)? as usize + 11;
                                lens.resize(lens.len() + rep, 0);
                            }
                            _ => return Err("invalid code length symbol".to_string()),
                        }
                    }
                    if lens.len() != hlit + hdist {
                        return Err("code length run overflowed HLIT+HDIST".to_string());
                    }
                    (
                        HuffDecoder::from_lengths(&lens[..hlit])?,
                        HuffDecoder::from_lengths(&lens[hlit..])?,
                    )
                };

                loop {
                    let sym = lit_dec.decode(&mut br)?;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else if sym <= 285 {
                        let lidx = (sym - 257) as usize;
                        let length = LENGTH_BASE[lidx] as usize
                            + br.read_bits(LENGTH_EXTRA[lidx] as u32)? as usize;
                        let dsym = dist_dec.decode(&mut br)? as usize;
                        if dsym >= 30 {
                            return Err("invalid distance symbol".to_string());
                        }
                        let dist = DIST_BASE[dsym] as usize
                            + br.read_bits(DIST_EXTRA[dsym] as u32)? as usize;
                        if dist == 0 || dist > out.len() {
                            return Err("DEFLATE backreference before start of output".to_string());
                        }
                        out.reserve(length);
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    } else {
                        return Err("reserved literal/length symbol".to_string());
                    }
                }
            }
            _ => return Err("reserved DEFLATE block type 3".to_string()),
        }
        if bfinal != 0 {
            break;
        }
    }
    br.align_to_byte();
    Ok((out, br.consumed_bytes()))
}

pub fn inflate_raw(data: &[u8]) -> Result<Vec<u8>, String> {
    let (out, _) = inflate_raw_prefix(data)?;
    Ok(out)
}

/// Decompress a GZIP (RFC 1952) member starting at `data[start..]`, returning
/// `(inflated_bytes, consumed_gzip_member_bytes)`.
pub fn inflate_gzip_at(data: &[u8], start: usize) -> Result<(Vec<u8>, usize), String> {
    let s = data
        .get(start..)
        .ok_or_else(|| "gzip offset out of bounds".to_string())?;
    if s.len() < 18 || s[0] != 0x1f || s[1] != 0x8b || s[2] != 0x08 {
        return Err("missing gzip deflate header".to_string());
    }
    let flg = s[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        // FEXTRA
        if pos + 2 > s.len() {
            return Err("truncated gzip FEXTRA".to_string());
        }
        let xlen = u16::from_le_bytes([s[pos], s[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if flg & 0x08 != 0 {
        // FNAME
        while pos < s.len() && s[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x10 != 0 {
        // FCOMMENT
        while pos < s.len() && s[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x02 != 0 {
        // FHCRC
        pos += 2;
    }
    if pos > s.len() {
        return Err("truncated gzip header".to_string());
    }
    let (inflated, body_len) = inflate_raw_prefix(&s[pos..])?;
    let trailer_pos = pos + body_len;
    if trailer_pos + 8 > s.len() {
        return Err("truncated gzip trailer".to_string());
    }
    let expected_crc = u32::from_le_bytes([
        s[trailer_pos],
        s[trailer_pos + 1],
        s[trailer_pos + 2],
        s[trailer_pos + 3],
    ]);
    let expected_isize = u32::from_le_bytes([
        s[trailer_pos + 4],
        s[trailer_pos + 5],
        s[trailer_pos + 6],
        s[trailer_pos + 7],
    ]);
    if crc32(&inflated) != expected_crc || (inflated.len() as u32) != expected_isize {
        return Err("gzip CRC32 or ISIZE mismatch".to_string());
    }
    Ok((inflated, trailer_pos + 8))
}

// ── Deflate (Compression: LZ77 + Optimal Package-Merge Dynamic Huffman) ─────

#[derive(Clone, Copy)]
enum Token {
    Lit(u8),
    Match { len: u16, dist: u16 },
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bit_buf: u64,
    bits_in_buf: u32,
}

impl BitWriter {
    #[inline]
    fn write_bits(&mut self, val: u32, n: u32) {
        if n == 0 {
            return;
        }
        self.bit_buf |= ((val as u64) & ((1u64 << n) - 1)) << self.bits_in_buf;
        self.bits_in_buf += n;
        while self.bits_in_buf >= 8 {
            self.bytes.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bits_in_buf -= 8;
        }
    }

    #[inline]
    fn write_huff(&mut self, code_msb: u16, len: u8) {
        // Canonical Huffman codes in DEFLATE are transmitted MSB-first.
        let rev = code_msb.reverse_bits() >> (16 - len as u32);
        self.write_bits(rev as u32, len as u32);
    }

    fn align_to_byte(&mut self) {
        if self.bits_in_buf > 0 {
            self.bytes.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf = 0;
            self.bits_in_buf = 0;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align_to_byte();
        self.bytes
    }
}

#[inline]
fn len_code(len: u16) -> (usize, u8, u32) {
    for i in (0..LENGTH_BASE.len()).rev() {
        if len >= LENGTH_BASE[i] {
            let extra = LENGTH_EXTRA[i];
            let eb = (len - LENGTH_BASE[i]) as u32;
            return (257 + i, extra, eb);
        }
    }
    unreachable!()
}

#[inline]
fn dist_code(dist: u16) -> (usize, u8, u32) {
    for i in (0..DIST_BASE.len()).rev() {
        if dist >= DIST_BASE[i] {
            let extra = DIST_EXTRA[i];
            let eb = (dist - DIST_BASE[i]) as u32;
            return (i, extra, eb);
        }
    }
    unreachable!()
}

/// Package-Merge length-limited optimal prefix code builder (`max_bits <= 15`).
fn build_code_lengths(freqs: &[u64], max_bits: u8) -> Vec<u8> {
    let n = freqs.len();
    let mut active: Vec<(u64, usize)> = freqs
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, f)| f > 0)
        .map(|(sym, f)| (f, sym))
        .collect();
    let mut lengths = vec![0u8; n];
    if active.is_empty() {
        return lengths;
    }
    if active.len() == 1 {
        lengths[active[0].1] = 1;
        return lengths;
    }
    active.sort_by_key(|&(f, sym)| (f, sym));
    let m = active.len();
    let max_b = (max_bits as usize).min(15);

    // Each package stores `(total_weight, Vec<active_index>)`.
    let base: Vec<(u64, Vec<usize>)> = active
        .iter()
        .enumerate()
        .map(|(idx, &(f, _))| (f, vec![idx]))
        .collect();

    let mut current = base.clone();
    for _level in 1..max_b {
        let mut paired = Vec::with_capacity(current.len() / 2);
        let mut i = 0;
        while i + 1 < current.len() {
            let w = current[i].0 + current[i + 1].0;
            let mut syms = current[i].1.clone();
            syms.extend_from_slice(&current[i + 1].1);
            paired.push((w, syms));
            i += 2;
        }
        // Merge `base` and `paired` sorted by weight.
        let mut merged = Vec::with_capacity(base.len() + paired.len());
        let (mut a, mut b) = (0, 0);
        while a < base.len() && b < paired.len() {
            if base[a].0 <= paired[b].0 {
                merged.push(base[a].clone());
                a += 1;
            } else {
                merged.push(paired[b].clone());
                b += 1;
            }
        }
        merged.extend_from_slice(&base[a..]);
        merged.extend_from_slice(&paired[b..]);
        current = merged;
    }

    let take = 2 * m - 2;
    for (_, syms) in current.into_iter().take(take) {
        for idx in syms {
            lengths[active[idx].1] += 1;
        }
    }
    lengths
}

fn canonical_codes(lengths: &[u8]) -> Vec<u16> {
    let mut bl_count = [0u16; 16];
    for &l in lengths {
        if l > 0 {
            bl_count[l as usize] += 1;
        }
    }
    let mut next_code = [0u16; 16];
    let mut code = 0u16;
    for bits in 1..=15 {
        code = (code + bl_count[bits - 1]) << 1;
        next_code[bits] = code;
    }
    let mut codes = vec![0u16; lengths.len()];
    for (sym, &len) in lengths.iter().enumerate() {
        if len > 0 {
            codes[sym] = next_code[len as usize];
            next_code[len as usize] += 1;
        }
    }
    codes
}

#[derive(Clone, Copy)]
enum ClOp {
    Sym(u8),
    Rep16(u8),  // 3..=6
    Zero17(u8), // 3..=10
    Zero18(u8), // 11..=138
}

fn rle_code_lengths(lens: &[u8]) -> Vec<ClOp> {
    let mut ops = Vec::new();
    let mut i = 0;
    while i < lens.len() {
        let v = lens[i];
        let mut run = 1usize;
        while i + run < lens.len() && lens[i + run] == v {
            run += 1;
        }
        if v == 0 {
            let mut rem = run;
            while rem >= 11 {
                let chunk = rem.min(138);
                ops.push(ClOp::Zero18(chunk as u8));
                rem -= chunk;
            }
            if rem >= 3 {
                ops.push(ClOp::Zero17(rem as u8));
                rem = 0;
            }
            for _ in 0..rem {
                ops.push(ClOp::Sym(0));
            }
        } else {
            ops.push(ClOp::Sym(v));
            let mut rem = run - 1;
            while rem >= 3 {
                let chunk = rem.min(6);
                ops.push(ClOp::Rep16(chunk as u8));
                rem -= chunk;
            }
            for _ in 0..rem {
                ops.push(ClOp::Sym(v));
            }
        }
        i += run;
    }
    ops
}

/// Tokenize `data[range]` using LZ77 over the full input `data` (so blocks past 0
/// can still reference the preceding 32 KiB sliding window!).
fn lz77_tokenize(
    data: &[u8],
    block_start: usize,
    block_end: usize,
    max_chain: usize,
    good_len: usize,
    nice_len: usize,
) -> Vec<Token> {
    const WINDOW: usize = 32768;
    const HASH_BITS: usize = 15;
    const HASH_SIZE: usize = 1 << HASH_BITS;

    let hash3 = |pos: usize| -> usize {
        let b0 = data[pos] as usize;
        let b1 = data[pos + 1] as usize;
        let b2 = data[pos + 2] as usize;
        ((b0 << 10) ^ (b1 << 5) ^ b2) & (HASH_SIZE - 1)
    };

    let mut head = vec![u32::MAX; HASH_SIZE];
    let mut prev = vec![u32::MAX; WINDOW];

    let warm_start = block_start.saturating_sub(WINDOW);
    for p in warm_start..block_start {
        if p + 3 <= block_end {
            let h = hash3(p);
            prev[p & (WINDOW - 1)] = head[h];
            head[h] = p as u32;
        }
    }

    let find_best = |pos: usize, head: &[u32], prev: &[u32], prev_len: usize| -> (usize, usize) {
        if pos + 3 > block_end {
            return (0, 0);
        }
        let max_len = (block_end - pos).min(258);
        if max_len < 3 {
            return (0, 0);
        }
        let h = hash3(pos);
        let mut cur = head[h];
        let min_pos = pos.saturating_sub(WINDOW);
        let chain_limit = if prev_len >= good_len {
            max_chain >> 2
        } else {
            max_chain
        };
        let mut best_len = 2usize;
        let mut best_dist = 0usize;
        let mut steps = 0usize;

        while cur != u32::MAX && (cur as usize) >= min_pos && steps < chain_limit {
            let cand = cur as usize;
            if cand < pos
                && data[cand + best_len.min(max_len - 1)] == data[pos + best_len.min(max_len - 1)]
                && data[cand] == data[pos]
                && data[cand + 1] == data[pos + 1]
            {
                let mut l = 2usize;
                while l < max_len && data[cand + l] == data[pos + l] {
                    l += 1;
                }
                let dist = pos - cand;
                // Prefer closer distance on length 3; strictly longer otherwise.
                if l > best_len && (l > 3 || dist <= 4096) {
                    best_len = l;
                    best_dist = dist;
                    if l >= nice_len.min(max_len) {
                        break;
                    }
                }
            }
            let next = prev[cand & (WINDOW - 1)];
            if next >= cur {
                break;
            }
            cur = next;
            steps += 1;
        }
        if best_len >= 3 {
            (best_len, best_dist)
        } else {
            (0, 0)
        }
    };

    let insert = |pos: usize, head: &mut [u32], prev: &mut [u32]| {
        if pos + 3 <= block_end {
            let h = hash3(pos);
            prev[pos & (WINDOW - 1)] = head[h];
            head[h] = pos as u32;
        }
    };

    let mut tokens = Vec::with_capacity((block_end - block_start) / 2 + 16);
    let mut pos = block_start;
    while pos < block_end {
        let (m_len, m_dist) = find_best(pos, &head, &prev, 0);
        insert(pos, &mut head, &mut prev);
        if m_len >= 3 {
            // Lazy match check at pos + 1 (like zlib level 9).
            if m_len < nice_len && pos + 1 < block_end {
                let (next_len, next_dist) = find_best(pos + 1, &head, &prev, m_len);
                if next_len > m_len + (if next_dist > m_dist * 8 { 1 } else { 0 }) {
                    tokens.push(Token::Lit(data[pos]));
                    pos += 1;
                    insert(pos, &mut head, &mut prev);
                    tokens.push(Token::Match {
                        len: next_len as u16,
                        dist: next_dist as u16,
                    });
                    for k in 1..next_len {
                        insert(pos + k, &mut head, &mut prev);
                    }
                    pos += next_len;
                    continue;
                }
            }
            tokens.push(Token::Match {
                len: m_len as u16,
                dist: m_dist as u16,
            });
            for k in 1..m_len {
                insert(pos + k, &mut head, &mut prev);
            }
            pos += m_len;
        } else {
            tokens.push(Token::Lit(data[pos]));
            pos += 1;
        }
    }
    tokens
}

fn write_dynamic_block(bw: &mut BitWriter, tokens: &[Token], is_final: bool) {
    let mut lit_freqs = [0u64; 286];
    let mut dist_freqs = [0u64; 30];
    lit_freqs[256] = 1; // EOB
    for &t in tokens {
        match t {
            Token::Lit(b) => lit_freqs[b as usize] += 1,
            Token::Match { len, dist } => {
                let (ls, _, _) = len_code(len);
                let (ds, _, _) = dist_code(dist);
                lit_freqs[ls] += 1;
                dist_freqs[ds] += 1;
            }
        }
    }
    if dist_freqs.iter().all(|&f| f == 0) {
        dist_freqs[0] = 1;
    }

    let lit_lens = build_code_lengths(&lit_freqs, 15);
    let dist_lens = build_code_lengths(&dist_freqs, 15);
    let lit_codes = canonical_codes(&lit_lens);
    let dist_codes = canonical_codes(&dist_lens);

    let mut hlit = 286usize;
    while hlit > 257 && lit_lens[hlit - 1] == 0 {
        hlit -= 1;
    }
    let mut hdist = 30usize;
    while hdist > 1 && dist_lens[hdist - 1] == 0 {
        hdist -= 1;
    }

    let mut combined_lens = Vec::with_capacity(hlit + hdist);
    combined_lens.extend_from_slice(&lit_lens[..hlit]);
    combined_lens.extend_from_slice(&dist_lens[..hdist]);
    let cl_ops = rle_code_lengths(&combined_lens);

    let mut cl_freqs = [0u64; 19];
    for &op in &cl_ops {
        match op {
            ClOp::Sym(s) => cl_freqs[s as usize] += 1,
            ClOp::Rep16(_) => cl_freqs[16] += 1,
            ClOp::Zero17(_) => cl_freqs[17] += 1,
            ClOp::Zero18(_) => cl_freqs[18] += 1,
        }
    }
    let cl_lens = build_code_lengths(&cl_freqs, 7);
    let cl_codes = canonical_codes(&cl_lens);

    let mut hclen = 19usize;
    while hclen > 4 && cl_lens[CL_ORDER[hclen - 1]] == 0 {
        hclen -= 1;
    }

    bw.write_bits(u32::from(is_final), 1);
    bw.write_bits(2, 2); // Dynamic Huffman
    bw.write_bits((hlit - 257) as u32, 5);
    bw.write_bits((hdist - 1) as u32, 5);
    bw.write_bits((hclen - 4) as u32, 4);
    for i in 0..hclen {
        bw.write_bits(cl_lens[CL_ORDER[i]] as u32, 3);
    }
    for &op in &cl_ops {
        match op {
            ClOp::Sym(s) => bw.write_huff(cl_codes[s as usize], cl_lens[s as usize]),
            ClOp::Rep16(n) => {
                bw.write_huff(cl_codes[16], cl_lens[16]);
                bw.write_bits((n - 3) as u32, 2);
            }
            ClOp::Zero17(n) => {
                bw.write_huff(cl_codes[17], cl_lens[17]);
                bw.write_bits((n - 3) as u32, 3);
            }
            ClOp::Zero18(n) => {
                bw.write_huff(cl_codes[18], cl_lens[18]);
                bw.write_bits((n - 11) as u32, 7);
            }
        }
    }

    for &t in tokens {
        match t {
            Token::Lit(b) => bw.write_huff(lit_codes[b as usize], lit_lens[b as usize]),
            Token::Match { len, dist } => {
                let (ls, le, leb) = len_code(len);
                bw.write_huff(lit_codes[ls], lit_lens[ls]);
                bw.write_bits(leb, le as u32);
                let (ds, de, deb) = dist_code(dist);
                bw.write_huff(dist_codes[ds], dist_lens[ds]);
                bw.write_bits(deb, de as u32);
            }
        }
    }
    bw.write_huff(lit_codes[256], lit_lens[256]);
}

fn deflate_with_params(
    data: &[u8],
    block_size: usize,
    max_chain: usize,
    good_len: usize,
    nice_len: usize,
) -> Vec<u8> {
    if data.is_empty() {
        // Empty fixed block: BFINAL=1, BTYPE=01, EOB=0000000 => 2 bytes [0x03, 0x00]
        return vec![0x03, 0x00];
    }
    let mut bw = BitWriter::default();
    let mut offset = 0usize;
    while offset < data.len() {
        let end = (offset + block_size).min(data.len());
        let is_final = end == data.len();
        let tokens = lz77_tokenize(data, offset, end, max_chain, good_len, nice_len);
        write_dynamic_block(&mut bw, &tokens, is_final);
        offset = end;
    }
    let compressed = bw.finish();

    // Never expand worse than stored blocks if random incompressible data was passed.
    let stored_len = data.len() + 5 * data.len().div_ceil(65535);
    if compressed.len() > stored_len {
        return deflate_stored(data);
    }
    compressed
}

fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 5 * data.len().div_ceil(65535).max(1));
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
        return out;
    }
    let mut pos = 0;
    while pos < data.len() {
        let end = (pos + 65535).min(data.len());
        let is_final = end == data.len();
        let len = (end - pos) as u16;
        let nlen = !len;
        out.push(u8::from(is_final));
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&data[pos..end]);
        pos = end;
    }
    out
}

/// Fast high-ratio raw RFC 1951 DEFLATE for firmware blobs (`iwlwifi-*.ucode`).
pub fn deflate_raw(data: &[u8]) -> Vec<u8> {
    deflate_with_params(data, 65536, 512, 32, 258)
}

/// Exhaustive best-size raw RFC 1951 DEFLATE for tight fixed-size boot stages
/// (like `patch_limine_bios`, where Limine 7.13.3 stage2 has ~5 bytes of slack).
pub fn deflate_raw_best(data: &[u8]) -> Vec<u8> {
    let mut best: Option<Vec<u8>> = None;
    for &block_size in &[
        4096usize,
        8192,
        12288,
        16384,
        24576,
        32768,
        data.len().max(1),
    ] {
        for &(max_chain, good_len, nice_len) in &[
            (4096usize, 32usize, 258usize),
            (4096, 258, 258),
            (1024, 16, 128),
        ] {
            let cand = deflate_with_params(data, block_size, max_chain, good_len, nice_len);
            if best.as_ref().is_none_or(|b| cand.len() < b.len()) {
                best = Some(cand);
            }
        }
    }
    best.unwrap_or_else(|| deflate_raw(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_empty_repetitive_and_pseudo_random() {
        for sample in [
            Vec::new(),
            b"hello world hello world hello world!".to_vec(),
            vec![b'W'; 80 * 1024],
            (0..50_000u32)
                .map(|i| ((i.wrapping_mul(2654435761) >> 16) ^ (i % 97)) as u8)
                .collect::<Vec<u8>>(),
        ] {
            let packed = deflate_raw(&sample);
            let back = inflate_raw(&packed).expect("inflate");
            assert_eq!(back, sample);
        }
    }
}
