//! Saved-page and HTTP(S) resource loading for the host renderer.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
pub(super) static LIVE: AtomicBool = AtomicBool::new(false);
pub(super) static NAV_PENDING: AtomicUsize = AtomicUsize::new(0);
pub(super) fn interrupted() -> bool {
    NAV_PENDING.load(Ordering::Acquire) != 0
}

pub(super) fn file_for(root: &Path, url: &str) -> Option<PathBuf> {
    let rest = url.split_once("://")?.1;
    let rest = rest.split(['?', '#']).next()?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if root.as_os_str().is_empty() || host.is_empty() || matches!(host, "." | "..") {
        return None;
    }
    let base = root.canonicalize().ok()?;
    let origin = base.join(host).canonicalize().ok()?;
    if !origin.starts_with(&base) {
        return None;
    }
    let mut p = origin.join(path);
    if path.is_empty() || path.ends_with('/') {
        p = p.join("index.html");
    }
    let p = p.canonicalize().ok()?;
    (p.starts_with(origin) && p.is_file()).then_some(p)
}

pub(super) fn load(root: &Path, url: &str) -> Option<Vec<u8>> {
    std::fs::read(file_for(root, url)?).ok()
}

/// Curl supplies HTTP(S) bytes to the host renderer. Keep body and status on
/// anonymous pipes so concurrent windows cannot overwrite another page's data.
pub(super) fn live(url: &str, ask: &sex_js::FetchAsk) -> (u16, String, Vec<u8>) {
    request(url, ask, false, None)
}

// A viewer fetch checks each redirect before making the next request. Other
// resource loaders retain their navigation and offline-fixture behavior.
pub(super) fn viewer_fetch(page_origin: &str, url: &str, ask: &sex_js::FetchAsk) -> (u16, String, Vec<u8>) {
    let failure = || (0, String::new(), Vec::new());
    let mut next = url.to_owned();
    let mut redirected_get = None;
    for _ in 0..=10 {
        let ask = redirected_get.as_ref().unwrap_or(ask);
        let Ok(target) = sex_fetch::Url::parse(&next) else { return failure() };
        let authority = next.split_once("://").map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
        if authority.is_none_or(|a| a.contains('@')) || next.contains('\\') || next.bytes().any(|b| b.is_ascii_control()) {
            return failure();
        }
        let cross = target.origin() != page_origin;
        if cross && ((page_origin.starts_with("https://") && !target.secure)
            || ask.credentials || !ask.body.is_empty() || !ask.headers.is_empty()
            || !(ask.method.is_empty() || ask.method == "GET")) {
            return failure();
        }
        let canonical = format!("{}{}", target.origin(), target.target);
        let (status, effective, response) = request(&canonical, ask, true, cross.then_some(page_origin));
        if status == 0 { return failure() }
        let Some((headers, body)) = response_head(&response) else { return failure() };
        let field = |name: &str| {
            let mut fields = headers.lines().filter_map(|line| line.split_once(':'))
                .filter(|(key, _)| key.eq_ignore_ascii_case(name));
            let value = fields.next()?.1.trim_matches([' ', '\t']);
            fields.next().is_none().then_some(value)
        };
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if cross { return failure() }
            let Some(location) = field("location").and_then(|l| sex_web::sex_html::url::resolve(&canonical, l)) else { return failure() };
            if !sex_fetch::Url::parse(&location).is_ok_and(|to| to.origin() == page_origin) { return failure() }
            if (matches!(status, 301 | 302) && ask.method == "POST")
                || (status == 303 && !matches!(ask.method.as_str(), "" | "GET" | "HEAD"))
            {
                let mut get = ask.clone();
                get.method = "GET".to_owned();
                get.body.clear();
                get.headers = ask.header_pairs().into_iter().filter(|(name, _)| {
                    !["content-type", "content-encoding", "content-language", "content-location", "content-length"]
                        .iter().any(|h| name.eq_ignore_ascii_case(h))
                }).map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join("\n");
                redirected_get = Some(get);
            }
            next = location;
            continue;
        }
        if cross && !field("access-control-allow-origin").is_some_and(|v| v == "*" || v == page_origin) {
            return failure();
        }
        return (status, effective, body.to_vec());
    }
    failure()
}

fn response_head(mut bytes: &[u8]) -> Option<(&str, &[u8])> {
    loop {
        let end = bytes.windows(4).position(|b| b == b"\r\n\r\n")?;
        let head = std::str::from_utf8(&bytes[..end]).ok()?;
        let (status, fields) = head.split_once("\r\n").unwrap_or((head, ""));
        bytes = &bytes[end + 4..];
        if !status.starts_with("HTTP/") { return None }
        if status.split_whitespace().nth(1)?.starts_with('1') { continue }
        if fields.lines().any(|l| l.starts_with([' ', '\t']) || !l.contains(':')) { return None }
        return Some((fields, bytes));
    }
}

fn request(url: &str, ask: &sex_js::FetchAsk, single: bool, origin: Option<&str>) -> (u16, String, Vec<u8>) {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let failure = || (0, url.to_owned(), Vec::new());
    if interrupted() {
        return failure();
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return failure();
    }
    let mut c = Command::new("curl");
    c.args([
        "-q",
        "-sS",
        "--compressed",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--globoff",
        "--max-redirs",
        "10",
        "--connect-timeout",
        "8",
        "--max-time",
        "30",
        "--max-filesize",
        "67108864",
        "-w",
        "\n%{http_code}\n%{url_effective}",
        "-A",
        "Mozilla/5.0 Kaleidoscope/1.0",
    ]);
    if single {
        c.args(["--include", "--suppress-connect-headers", "--disallow-username-in-url"]);
    } else {
        c.arg("--location");
    }
    if let Some(origin) = origin {
        c.arg("-H").arg(format!("Origin: {origin}"));
    }
    if !ask.method.is_empty() && ask.method != "GET" {
        c.args(["-X", &ask.method]);
    }
    for (name, value) in ask.header_pairs() {
        if !name.starts_with('@') && !name.contains(['\r', '\n']) && !value.contains(['\r', '\n']) {
            c.arg("-H").arg(format!("{name}: {value}"));
        }
    }
    if !ask.body.is_empty() {
        c.args(["--data-binary", "@-"]);
    }
    let Ok(mut child) = c
        .arg("--")
        .arg(url)
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
    else {
        return failure();
    };
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            let _ = input.write_all(&ask.body);
        });
        let reader = scope.spawn(move || {
            let mut bytes = Vec::new();
            output.read_to_end(&mut bytes).map(|_| bytes)
        });
        loop {
            if interrupted() {
                let _ = child.kill();
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return reader.join().ok()?.ok(),
                Ok(Some(_)) => return None,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(8)),
            }
        }
    });
    let Some(mut body) = result else {
        return failure();
    };
    let Some(end_status) = body.iter().rposition(|b| *b == b'\n') else {
        return failure();
    };
    let final_url = String::from_utf8_lossy(&body[end_status + 1..]).into_owned();
    let Some(end_body) = body[..end_status].iter().rposition(|b| *b == b'\n') else {
        return failure();
    };
    let status = std::str::from_utf8(&body[end_body + 1..end_status])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    body.truncate(end_body);
    eprintln!("live {status} {} bytes", body.len());
    (status, final_url, body)
}

pub(super) fn resource(root: &Path, url: &str) -> Option<(String, Vec<u8>)> {
    if interrupted() {
        return None;
    }
    if let Some(bytes) = load(root, url) {
        return Some((url.into(), bytes));
    }
    if !LIVE.load(Ordering::Relaxed) {
        return None;
    }
    let (status, final_url, body) = live(url, &sex_js::FetchAsk::default());
    (200..300).contains(&status).then_some((final_url, body))
}
pub(super) fn load_script(root: &Path, url: &str) -> Option<Vec<u8>> {
    resource(root, url).map(|(_, b)| b)
}

#[cfg(test)]
mod tests {
    use super::viewer_fetch;
    use sex_js::FetchAsk;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn viewer_cross_origin_get() {
        let page = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let resources = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://{}", page.local_addr().unwrap());
        let target = format!("http://{}/icon", resources.local_addr().unwrap());
        let ask = FetchAsk::default();
        // Rejected requests must never reach the resource server.
        for invalid in [
            FetchAsk { credentials: true, ..ask.clone() },
            FetchAsk { headers: "X-Custom: 1".into(), ..ask.clone() },
            FetchAsk { method: "POST".into(), ..ask.clone() },
            FetchAsk { body: vec![1], ..ask.clone() },
        ] {
            assert_eq!(viewer_fetch(&origin, &target, &invalid).0, 0);
        }
        assert_eq!(viewer_fetch("https://secure.test", &target, &ask).0, 0);
        assert_eq!(viewer_fetch(&origin, &target.replace("://", "://user@"), &ask).0, 0);
        let responses = [
            (200, format!("Access-Control-Allow-Origin: {origin}"), true),
            (200, "Access-Control-Allow-Origin: *".into(), true),
            (200, "Access-Control-Allow-Origin: http://different.test".into(), false),
            (200, "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Origin: *".into(), false),
            (200, "X-Other: value".into(), false),
            (302, format!("Access-Control-Allow-Origin: *\r\nLocation: {origin}/redirected"), false),
        ];
        std::thread::scope(|scope| {
            let origin = &origin;
            let responses = &responses;
            scope.spawn(move || {
                for (status, headers, _) in responses {
                    let (mut socket, _) = resources.accept().unwrap();
                    let reader = BufReader::new(&socket);
                    let request: Vec<_> = reader.lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
                    assert_eq!(request[0], "GET /icon HTTP/1.1");
                    assert!(request.iter().any(|l| l == &format!("Origin: {origin}")));
                    assert!(!request.iter().any(|l| l.to_ascii_lowercase().starts_with("cookie:")));
                    write!(socket, "HTTP/1.1 {status} response\r\n{headers}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nicon").unwrap();
                }
            });
            for (_, _, allowed) in responses {
                let (status, _, body) = viewer_fetch(origin, &target, &ask);
                if *allowed { assert_eq!((status, body), (200, b"icon".to_vec())); }
                else { assert_eq!((status, body), (0, Vec::new())); }
            }
        });
        page.set_nonblocking(true).unwrap();
        assert_eq!(page.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    #[ignore = "requires public internet"]
    fn youtube_public_icon() {
        let (_, _, body) = viewer_fetch("https://www.youtube.com",
            "https://fonts.gstatic.com/s/i/youtube_outline_experimental/search/v17/24px.svg",
            &FetchAsk::default());
        assert!(body.windows(4).any(|w| w == b"<svg"));
    }
}
