// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_pdx::wink_advert::*;

fn put(a: &mut Adverts, advert: &[u8; ADVERT_BYTES], now: u64) {
    for (x, y) in put_requests(advert) { assert_eq!(a.handle(Caller::Cufflinks, x, y, now), None); }
}
fn read(a: &mut Adverts, now: u64) -> Option<[u8; ADVERT_BYTES]> {
    let (seq, _) = decode_latest(a.handle(Caller::Reader, request(LATEST, 0, 0), 0, now)?)?;
    assemble(get_requests(seq).map(|r| a.handle(Caller::Reader, r, 0, now).unwrap()))
}

#[test]
fn hands_the_newest_advert_to_readers_only() {
    let mut a = Adverts::new();
    assert_eq!(read(&mut a, 0), None);
    let one: [u8; 20] = core::array::from_fn(|i| i as u8 + 1);
    let two: [u8; 20] = core::array::from_fn(|i| 200 - i as u8);
    put(&mut a, &one, 10);
    assert_eq!(read(&mut a, 20), Some(one));
    put(&mut a, &two, 30);
    assert_eq!(read(&mut a, 40), Some(two));
    // The phone repeats its advert: the repeat is the newest.
    put(&mut a, &one, 50);
    assert_eq!(read(&mut a, 55), Some(one));
    // Others get nothing, and their PUTs are ignored.
    assert_eq!(a.handle(Caller::Other, request(LATEST, 0, 0), 0, 60).and_then(decode_reply), Some(DENIED as u64));
    for (x, y) in put_requests(&[9; 20]) { a.handle(Caller::Other, x, y, 70); }
    assert_eq!(read(&mut a, 70), Some(one));
    // Cufflinks may not read them back.
    assert_eq!(a.handle(Caller::Cufflinks, request(LATEST, 0, 0), 0, 60).and_then(decode_reply), Some(DENIED as u64));
    // Old adverts are not handed out.
    assert_eq!(read(&mut a, 50 + MAX_AGE_MS + 1), None);
}

#[test]
fn a_half_sent_advert_is_dropped_and_only_four_are_kept() {
    let mut a = Adverts::new();
    let r = put_requests(&[7; 20]);
    a.handle(Caller::Cufflinks, r[0].0, r[0].1, 0);
    a.handle(Caller::Cufflinks, r[2].0, r[2].1, 0);
    assert_eq!(read(&mut a, 0), None);
    let mut seqs = Vec::new();
    for n in 0..6u8 {
        put(&mut a, &[n; 20], n as u64);
        seqs.push(decode_latest(a.handle(Caller::Reader, request(LATEST, 0, 0), 0, n as u64).unwrap()).unwrap().0);
    }
    assert_eq!(read(&mut a, 10), Some([5; 20]));
    // The two oldest were replaced; the last four are still there.
    let get = |a: &mut Adverts, seq| assemble(get_requests(seq).map(|r| a.handle(Caller::Reader, r, 0, 10).unwrap()));
    assert_eq!(get(&mut a, seqs[0]), None);
    for (i, s) in seqs.iter().enumerate().skip(2) { assert_eq!(get(&mut a, *s), Some([i as u8; 20])); }
}
