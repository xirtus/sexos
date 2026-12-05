use super::*;

fn entry(name: &str, hosts: &[&str], programs: &[&str], value: &str) -> Entry {
    Entry {
        name: name.into(), kind: Kind::ApiKey,
        hosts: hosts.iter().map(|h| String::from(*h)).collect(),
        programs: programs.iter().map(|p| String::from(*p)).collect(),
        note: "for mods".into(), value: value.as_bytes().to_vec(), created: 1_700_000_000, last_used: 0,
    }
}

#[test]
fn hosts_match_exactly_or_below_a_wildcard() {
    assert!(host_matches(b"api.nexusmods.com", b"API.nexusmods.com"));
    assert!(!host_matches(b"api.nexusmods.com", b"nexusmods.com"));
    assert!(!host_matches(b"api.nexusmods.com", b"api.nexusmods.com.evil.net"));
    assert!(host_matches(b"*.stripe.com", b"api.stripe.com"));
    assert!(host_matches(b"*.stripe.com", b"a.b.stripe.com"));
    assert!(!host_matches(b"*.stripe.com", b"stripe.com"));
    assert!(!host_matches(b"*.stripe.com", b"evilstripe.com"));
    assert!(!host_matches(b"*.stripe.com", b".stripe.com"));
    assert!(!valid_pattern(b"*.com"));
    assert!(!valid_pattern(b"*"));
    assert!(!valid_pattern(b"a..b"));
    assert!(!valid_pattern(b"exa mple.com"));
    assert!(host_list_matches(b"github.com,*.github.com", b"api.github.com"));
    assert!(!host_list_matches(b"github.com,*.github.com", b"gitlab.com"));
}

#[test]
fn fill_replaces_only_this_entry() {
    let req = b"GET /v1/games HTTP/1.1\r\nHost: api.nexusmods.com\r\napikey: {{secret nexusmods.com}}\r\n\r\n";
    let out = fill(req, b"nexusmods.com", b"KEY123", 4096).unwrap();
    assert_eq!(out, b"GET /v1/games HTTP/1.1\r\nHost: api.nexusmods.com\r\napikey: KEY123\r\n\r\n".to_vec());
    assert_eq!(fill(b"GET / HTTP/1.1\r\n\r\n", b"x", b"v", 4096), Err(FillError::Missing));
    assert_eq!(fill(b"a: {{secret x}} b: {{secret y}}", b"x", b"v", 4096), Err(FillError::Other));
    assert_eq!(fill(b"a: {{secret x", b"x", b"v", 4096), Err(FillError::Other));
    assert_eq!(fill(b"a: {{secret x}}", b"x", &[b'v'; 100], 50), Err(FillError::TooLong));
    assert_eq!(fill(b"{{secret x}}{{secret x}}", b"x", b"ab", 64).unwrap(), b"abab".to_vec());
    assert_eq!(fill(b"authorization: Basic {{secret nas.lan base64}}\r\n", b"nas.lan", b"user:pass", 128).unwrap(), b"authorization: Basic dXNlcjpwYXNz\r\n".to_vec());
    assert_eq!(fill(b"{{secret nas.lan base64}}", b"nas.lan", b"f", 64).unwrap(), b"Zg==".to_vec());
    assert_eq!(fill(b"{{secret nas.lan hex}}", b"nas.lan", b"f", 64), Err(FillError::Other));
    assert_eq!(fill(b"GET /x?a=1&key={{secret%20steampowered.com}} HTTP/1.1\r\n\r\n", b"steampowered.com", b"ABC", 4096).unwrap(), b"GET /x?a=1&key=ABC HTTP/1.1\r\n\r\n".to_vec());
    assert_eq!(fill(b"{{secret%20nas.lan%20base64}} {{secret nas.lan}}", b"nas.lan", b"f", 64).unwrap(), b"Zg== f".to_vec());
    assert_eq!(fill(b"{{secret%20other}}", b"nas.lan", b"f", 64), Err(FillError::Other));
}

#[test]
fn fill_mail_sign_ins() {
    // AUTHENTICATE PLAIN: base64 of NUL user NUL password (RFC 4616).
    let line = b"v1 AUTHENTICATE PLAIN {{secret mail.example plain me@example.org}}\r\n";
    let out = fill(line, b"mail.example", b"hunter2", 1024).unwrap();
    assert_eq!(out, b"v1 AUTHENTICATE PLAIN AG1lQGV4YW1wbGUub3JnAGh1bnRlcjI=\r\n".to_vec());
    // XOAUTH2: user=..^Aauth=Bearer token^A^A.
    let out = fill(b"AUTH XOAUTH2 {{secret gmail xoauth2 a@b.c}}", b"gmail", b"tok", 1024).unwrap();
    assert_eq!(out, b"AUTH XOAUTH2 dXNlcj1hQGIuYwFhdXRoPUJlYXJlciB0b2sBAQ==".to_vec());
    // A user name with a space or a brace, or none, is not a placeholder of this entry.
    assert_eq!(fill(b"{{secret gmail plain }}", b"gmail", b"x", 64), Err(FillError::Other));
    assert_eq!(fill(b"{{secret gmail plain a b}}", b"gmail", b"x", 64), Err(FillError::Other));
    assert_eq!(fill(b"{{secret gmailx plain a}}", b"gmail", b"x", 64), Err(FillError::Other));
    assert!(valid_user(b"me@example.org") && !valid_user(b"a}b") && !valid_user(b""));
}

#[test]
fn entries_refuse_line_breaks_and_bad_names() {
    assert_eq!(entry("ok", &["a.com"], &["sexport"], "v").check(), Ok(()));
    assert_eq!(entry("bad name", &["a.com"], &[], "v").check(), Err(Invalid::Name));
    assert_eq!(entry("n", &[], &[], "v").check(), Err(Invalid::Hosts));
    assert_eq!(entry("n", &["*.com"], &[], "v").check(), Err(Invalid::Hosts));
    assert_eq!(entry("n", &["a.com"], &["../x"], "v").check(), Err(Invalid::Programs));
    assert_eq!(entry("n", &["a.com"], &[], "v\r\nX-Evil: 1").check(), Err(Invalid::Value));
    assert_eq!(entry("n", &["a.com"], &[], "").check(), Err(Invalid::Value));
}

#[test]
fn store_round_trips_and_replaces_by_name() {
    let mut s = Store::new([7; 32]);
    s.put(entry("nexusmods.com", &["api.nexusmods.com"], &["sexport"], "K1")).unwrap();
    s.put(entry("GITHUB_TOKEN", &["github.com", "*.github.com"], &["sexport", "vegavis"], "ghp")).unwrap();
    let mut newer = entry("nexusmods.com", &["api.nexusmods.com"], &["sexport"], "K2");
    newer.created = 5;
    s.put(newer).unwrap();
    assert_eq!(s.entries.len(), 2);
    assert_eq!(s.get(b"nexusmods.com").unwrap().value, b"K2");
    assert_eq!(s.get(b"nexusmods.com").unwrap().created, 1_700_000_000);
    let bytes = s.encode();
    let back = Store::decode(&bytes).unwrap();
    assert_eq!(back, s);
    assert_eq!(back.usable(b"vegavis").count(), 1);
    assert_eq!(back.usable(b"sexport").count(), 2);
    assert_eq!(back.usable(b"loom").count(), 0);
    assert!(Store::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(Store::decode(&longer).is_err());
    assert!(s.prune(b"GITHUB_TOKEN"));
    assert!(!s.prune(b"GITHUB_TOKEN"));
}

#[test]
fn store_is_full_at_its_limit() {
    let mut s = Store::new([1; 32]);
    for i in 0..ENTRIES_MAX { s.put(entry(&alloc::format!("k{}", i), &["a.com"], &[], "v")).unwrap(); }
    assert_eq!(s.put(entry("one-more", &["a.com"], &[], "v")), Err(Invalid::Full));
    assert!(s.encode().len() < STORE_MAX);
    let mut big = Store::new([1; 32]);
    let long = "v".repeat(VALUE_MAX);
    let added = (0..ENTRIES_MAX).take_while(|i| big.put(entry(&alloc::format!("k{}", i), &["a.com"], &[], &long)).is_ok()).count();
    assert!(added > 10 && added < ENTRIES_MAX);
    assert!(big.encode().len() <= STORE_MAX);
}

fn seal_all(key: &[u8; 32], data: &[u8]) -> Vec<u8> {
    let mut s = Sealer::new(key, [9; 16]);
    let mut out = s.header().to_vec();
    let mut pieces = data.chunks(CHUNK).peekable();
    if data.is_empty() { out.extend(s.seal(&[], true).unwrap()); }
    while let Some(p) = pieces.next() { out.extend(s.seal(p, pieces.peek().is_none()).unwrap()); }
    out
}
fn open_all(key: &[u8; 32], file: &[u8]) -> Result<Vec<u8>, SealError> {
    let mut o = Opener::new(key, file.get(..SEAL_HEADER).ok_or(SealError::Damaged)?)?;
    let body = &file[SEAL_HEADER..];
    let mut out = Vec::new();
    let mut pieces = body.chunks(CHUNK + TAG).peekable();
    if body.is_empty() { return Err(SealError::Damaged); }
    while let Some(p) = pieces.next() { out.extend(o.open(p, pieces.peek().is_none())?); }
    Ok(out)
}

#[test]
fn sealed_files_open_only_whole_and_with_the_same_key() {
    let master = [3u8; 32];
    let key = program_key(&master, b"sexport");
    assert_ne!(key, program_key(&master, b"vegavis"));
    for len in [0usize, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 17] {
        let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
        let file = seal_all(&key, &data);
        assert_eq!(file.len() as u64, sealed_size(len as u64));
        assert_eq!(open_all(&key, &file).unwrap(), data);
        if len > CHUNK {
            // Cut after a whole piece: the new last piece was not sealed as last.
            assert_eq!(open_all(&key, &file[..SEAL_HEADER + CHUNK + TAG]), Err(SealError::Damaged));
        }
    }
    let file = seal_all(&key, b"save game");
    assert_eq!(open_all(&program_key(&master, b"vegavis"), &file), Err(SealError::WrongKey));
    let mut bent = file.clone();
    let at = bent.len() - 3;
    bent[at] ^= 1;
    assert_eq!(open_all(&key, &bent), Err(SealError::Damaged));
    let mut header = file.clone();
    header[20] ^= 1;
    assert_eq!(open_all(&key, &header), Err(SealError::Damaged));
    assert_eq!(open_all(&key, b"not sealed at all, just some bytes"), Err(SealError::Damaged));
}
