// SPDX-License-Identifier: GPL-3.0-only
//! A test program for `std::process` on SexOS (crates/sex-std/src/process.rs), and the
//! child it starts. Run with no arguments it starts copies of itself and checks what
//! comes back; the last line is the score scripts/process_gate.py reads.
//!
//! As a child: `stdspawn exit N` ends with status N, `stdspawn sleep S` runs S seconds
//! and ends with 0, `stdspawn args A B C` ends with 0 if its arguments are exactly
//! `a b`, `` and `c"d\e` (quoting survives the trip), else 1. For pipes, environment
//! and working folder: `cat` copies stdin to stdout and says how much on stderr;
//! `streams` writes a line to each and ends with 5; `big N M` writes N bytes to stdout
//! and M to stderr, interleaved; `env K` prints K's value; `envis K V` ends with 0 when
//! K is V; `cwd` prints its working folder and the file `note.txt` there. For a build's
//! needs: `count` prints how many arguments it got, their bytes and the last one;
//! `envlen K` prints how long K's value is; `relay PROGRAM ARGS..` runs that and ends
//! with its status.
//!
//! `stdspawn fetch HOST PORT` (started with the network) reads a program file from
//! there into its own folder and runs it from there, as a build runs what it built.
use std::io::{ErrorKind, Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sex_std::process::CommandExt;

fn child(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str)? {
        "exit" => Some(args.get(1).and_then(|n| n.parse().ok()).unwrap_or(1)),
        "sleep" => {
            println!("sleeping");
            std::thread::sleep(Duration::from_secs(args.get(1).and_then(|n| n.parse().ok()).unwrap_or(1)));
            Some(0)
        }
        "args" => Some(if args[1..] == ["a b", "", "c\"d\\e"] { 0 } else { 1 }),
        "cat" => {
            let mut all = Vec::new();
            let r = std::io::stdin().read_to_end(&mut all);
            std::io::stdout().write_all(&all).ok()?;
            eprintln!("cat read {} bytes ({r:?})", all.len());
            Some(0)
        }
        "streams" => {
            println!("to stdout");
            eprintln!("to stderr");
            Some(5)
        }
        "big" => {
            let n: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(0);
            let m: usize = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(0);
            let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr());
            let (mut o, mut e) = (0, 0);
            while o < n || e < m {
                let a = (n - o).min(4000);
                if a > 0 { out.write_all(&pattern(o, a)).ok()?; o += a; }
                let b = (m - e).min(1000);
                if b > 0 { err.write_all(&pattern(e, b)).ok()?; e += b; }
            }
            out.flush().ok()?;
            Some(0)
        }
        "env" => {
            println!("{}", std::env::var(args.get(1)?).unwrap_or_else(|_| "<unset>".into()));
            Some(0)
        }
        "envis" => Some(if std::env::var(args.get(1)?).ok().as_deref() == args.get(2).map(String::as_str) { 0 } else { 1 }),
        "count" => {
            let rest = &args[1..];
            println!("{} {} {}", rest.len(), rest.iter().map(String::len).sum::<usize>(), rest.last().map_or("", String::as_str));
            Some(0)
        }
        "envlen" => {
            println!("{}", std::env::var(args.get(1)?).map_or(0, |v| v.len()));
            Some(0)
        }
        "relay" => Some(Command::new(args.get(1)?).args(&args[2..]).status().ok().and_then(|s| s.code()).unwrap_or(99)),
        "cwd" => {
            let here = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|e| format!("{e:?}"));
            let note = std::fs::read_to_string("note.txt").unwrap_or_else(|e| format!("{e:?}"));
            println!("{here}|{note}");
            Some(0)
        }
        _ => None,
    }
}

/// Bytes `at..at + n` of a pattern a reader can check.
fn pattern(at: usize, n: usize) -> Vec<u8> { (at..at + n).map(|i| b'a' + (i % 23) as u8).collect() }

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = child(&args) {
        sex_std::record(&format!("[stdspawn.child] args={args:?} exit={code}"));
        std::process::exit(code);
    }
    // `run +net stdspawn net`: a run that has the network may hand it on.
    if args.first().map(String::as_str) == Some("net") {
        let status = Command::new("stdspawn").args(["exit", "0"]).network(true).status();
        let ok = status.as_ref().is_ok_and(|s| s.success());
        println!("{} network handed on: {status:?}", if ok { "ok  " } else { "FAIL" });
        sex_std::record(&format!("[stdspawn.net] {} {status:?}", if ok { "ok" } else { "fail" }));
        return;
    }
    // `run +net stdspawn fetch HOST PORT`: a program file that arrived in this run's own
    // folder runs from there (`./tool`), in a child that shares the folder too.
    if args.first().map(String::as_str) == Some("fetch") {
        let got = (|| -> std::io::Result<(usize, Option<i32>, Option<i32>, String)> {
            let mut from = std::net::TcpStream::connect((args[1].as_str(), args[2].parse::<u16>().unwrap_or(0)))?;
            let mut elf = Vec::new();
            from.read_to_end(&mut elf)?;
            std::fs::create_dir_all("built/debug")?;
            std::fs::write("built/debug/tool", &elf)?;
            let plain = Command::new("./built/debug/tool").args(["exit", "9"]).status()?.code();
            // Sharing this run's folder, from a working folder its own child starts in too.
            let shared = Command::new("./built/debug/tool").args(["relay", "stdhello", "put", "made-by-tool.txt", "ok"]).current_dir("built").share_folder(true).status()?.code();
            Ok((elf.len(), plain, shared, std::fs::read_to_string("built/made-by-tool.txt").unwrap_or_default()))
        })();
        let ok = matches!(&got, Ok((n, Some(9), Some(0), made)) if *n > 0 && made == "ok");
        println!("{} a program file in this run's folder runs: {got:?}", if ok { "ok  " } else { "FAIL" });
        sex_std::record(&format!("[stdspawn.fetch] {} {got:?}", if ok { "ok" } else { "fail" }));
        return;
    }
    println!("std::process on SexOS");
    let (mut passed, mut total) = (0, 0);
    let mut check = |name: &str, ok: bool, what: String| {
        total += 1;
        if ok { passed += 1; }
        println!("{} {name}: {what}", if ok { "ok  " } else { "FAIL" });
        sex_std::record(&format!("[stdspawn.check] {} {name}: {what}", if ok { "ok" } else { "FAIL" }));
    };

    let me = std::process::id();
    check("process::id", me > 0, format!("{me}"));

    let status = Command::new("stdspawn").args(["exit", "7"]).status();
    check("status of exit 7", status.as_ref().is_ok_and(|s| s.code() == Some(7) && !s.success()), format!("{status:?}"));

    let status = Command::new("/bin/stdspawn").args(["exit", "0"]).status();
    check("/bin/NAME and success", status.as_ref().is_ok_and(|s| s.success() && s.code() == Some(0)), format!("{status:?}"));

    let status = Command::new("stdspawn").args(["args", "a b", "", "c\"d\\e"]).status();
    check("arguments with blanks and quotes", status.as_ref().is_ok_and(|s| s.success()), format!("{status:?}"));

    // A short run: not ended at once, then ended with 0.
    let short = Command::new("stdspawn").args(["sleep", "2"]).spawn();
    let ok = match short {
        Ok(mut c) => {
            let early = c.try_wait();
            let id = c.id();
            let end = c.wait();
            let after = c.try_wait();
            let what = format!("id={id} early={early:?} end={end:?} after={after:?}");
            let good = id > 0 && id != me && matches!(early, Ok(None)) && end.as_ref().is_ok_and(|s| s.success()) && after.as_ref().is_ok_and(|s| s.is_some_and(|s| s.success()));
            (good, what)
        }
        Err(e) => (false, format!("{e:?}")),
    };
    check("try_wait before the end, wait after", ok.0, ok.1);

    // A long run, ended by its starter: no status, so no code and no success.
    let long = Command::new("stdspawn").args(["sleep", "600"]).spawn();
    let ok = match long {
        Ok(mut c) => {
            let running = c.try_wait();
            let killed = c.kill();
            let t = Instant::now();
            let end = c.wait();
            let what = format!("running={running:?} kill={killed:?} end={end:?} in {:?}", t.elapsed());
            (matches!(running, Ok(None)) && killed.is_ok() && end.as_ref().is_ok_and(|s| s.code().is_none() && !s.success()) && t.elapsed() < Duration::from_secs(60), what)
        }
        Err(e) => (false, format!("{e:?}")),
    };
    check("kill", ok.0, ok.1);

    let missing = Command::new("no-such-program").status();
    check("missing program", missing.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound), format!("{missing:?}"));
    let bad = Command::new("../escape").status();
    check("a path outside the program store", bad.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound), format!("{bad:?}"));

    // This run was started without the network, so it cannot hand it on.
    let net = Command::new("stdspawn").args(["exit", "0"]).network(true).status();
    check("network refused", net.as_ref().is_err_and(|e| e.kind() == ErrorKind::PermissionDenied), format!("{net:?}"));

    // Pipes (Files' relay slots): output() takes both streams and the status.
    let out = Command::new("stdspawn").arg("streams").output();
    check("output() takes stdout, stderr and status", out.as_ref().is_ok_and(|o| o.status.code() == Some(5) && o.stdout == b"to stdout\n" && o.stderr == b"to stderr\n"),
          format!("{:?}", out.as_ref().map(|o| (o.status, String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()))));

    // stdin and stdout piped, more than the 4 KiB input ring at once.
    let sent = pattern(7, 20_000);
    let piped = Command::new("stdspawn").arg("cat").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let ok = match piped {
        Ok(mut c) => {
            let wrote = c.stdin.take().map(|mut i| i.write_all(&sent));
            let mut back = Vec::new();
            let read = c.stdout.take().map(|mut o| o.read_to_end(&mut back));
            let mut said = String::new();
            let _ = c.stderr.take().map(|mut e| e.read_to_string(&mut said));
            let end = c.wait();
            (back == sent && end.as_ref().is_ok_and(|s| s.success()) && said.trim() == "cat read 20000 bytes (Ok(20000))",
             format!("wrote={wrote:?} read={read:?} same={} said={said:?} end={end:?}", back == sent))
        }
        Err(e) => (false, format!("{e:?}")),
    };
    check("stdin and stdout piped", ok.0, ok.1);

    // Far more than the rings hold, on both streams at once: neither side is stuck.
    let big = Command::new("stdspawn").args(["big", "300000", "70000"]).output();
    check("output() of more than the rings hold", big.as_ref().is_ok_and(|o| o.status.success() && o.stdout == pattern(0, 300_000) && o.stderr == pattern(0, 70_000)),
          format!("{:?}", big.as_ref().map(|o| (o.status, o.stdout.len(), o.stderr.len()))));

    // A reader that goes away: the child's writes vanish and it still ends.
    let gone = Command::new("stdspawn").args(["big", "500000", "0"]).stdout(Stdio::piped()).spawn().and_then(|mut c| { drop(c.stdout.take()); c.wait() });
    check("stdout dropped early", gone.as_ref().is_ok_and(|s| s.success()), format!("{gone:?}"));

    // Writing to a child that ended is a broken pipe. (wait() closes stdin, so take it first.)
    let ended = Command::new("stdspawn").args(["exit", "0"]).stdin(Stdio::piped()).spawn().map(|mut c| { let stdin = c.stdin.take(); let _ = c.wait(); stdin.map(|mut i| i.write_all(b"late")) });
    check("stdin of an ended child", matches!(ended, Ok(Some(Err(ref e))) if e.kind() == ErrorKind::BrokenPipe), format!("{ended:?}"));

    // Null stdin is at its end at once.
    let empty = Command::new("stdspawn").arg("cat").stdin(Stdio::null()).output();
    check("null stdin", empty.as_ref().is_ok_and(|o| o.status.success() && o.stdout.is_empty()), format!("{:?}", empty.as_ref().map(|o| o.status)));

    // One child's stdout is the next one's stdin (`a | b`): far more than a ring holds.
    let handed = Command::new("stdspawn").args(["big", "150000", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().and_then(|mut first| {
        let second = Command::new("stdspawn").arg("cat").stdin(Stdio::from(first.stdout.take().unwrap())).stderr(Stdio::null()).output();
        let a = first.wait();
        second.map(|o| (a.is_ok_and(|s| s.success()), o.status, o.stdout))
    });
    check("a child's pipe to another child", handed.as_ref().is_ok_and(|(a, b, out)| *a && b.success() && *out == pattern(0, 150_000)),
          format!("{:?}", handed.as_ref().map(|(a, b, out)| (*a, *b, out.len()))));

    // A file as a child's stdout, then as another's stdin.
    let filed = (|| -> std::io::Result<(Option<i32>, String, Vec<u8>)> {
        let to = std::fs::File::create("streams.out")?;
        let status = Command::new("stdspawn").arg("streams").stdout(to).stderr(Stdio::null()).status()?;
        let wrote = std::fs::read_to_string("streams.out")?;
        let back = Command::new("stdspawn").arg("cat").stdin(std::fs::File::open("streams.out")?).stderr(Stdio::null()).output()?;
        Ok((status.code(), wrote, back.stdout))
    })();
    check("a file as stdout and as stdin", matches!(&filed, Ok((Some(5), wrote, back)) if wrote == "to stdout\n" && back == b"to stdout\n"), format!("{filed:?}"));

    // std::io::pipe: this program reads what the child writes, both streams in one pipe.
    let joined = (|| -> std::io::Result<(bool, usize)> {
        let (mut reader, writer) = std::io::pipe()?;
        let mut command = Command::new("stdspawn");
        command.args(["big", "90000", "30000"]).stdout(writer.try_clone()?).stderr(writer);
        let mut child = command.spawn()?;
        // The command holds the writing ends: the pipe ends once it and the child are done.
        drop(command);
        let mut all = Vec::new();
        reader.read_to_end(&mut all)?;
        Ok((child.wait()?.success(), all.len()))
    })();
    check("std::io::pipe as stdout and stderr", matches!(joined, Ok((true, 120_000))), format!("{joined:?}"));
    // The pipe alone: a thread writes, this one reads, the end arrives.
    let alone = std::io::pipe().and_then(|(mut r, mut w)| {
        let t = std::thread::spawn(move || w.write_all(&pattern(3, 200_000)));
        let mut all = Vec::new();
        r.read_to_end(&mut all)?;
        Ok(t.join().is_ok_and(|r| r.is_ok()) && all == pattern(3, 200_000))
    });
    check("std::io::pipe between threads", alone.as_ref().is_ok_and(|ok| *ok), format!("{alone:?}"));

    // Inherited streams: the child's lines come out of this run's own stdout and stderr.
    let inherited = Command::new("stdspawn").arg("streams").status();
    check("inherited stdout and stderr", inherited.as_ref().is_ok_and(|s| s.code() == Some(5)), format!("{inherited:?}"));

    // An argument line far longer than one message holds, and an `@file` word (a
    // compiler's argument file, which is no grant).
    let many: Vec<String> = (0..120).map(|i| format!("--extern=crate{i}=/target/debug/deps/libcrate{i}-0123456789abcdef.rlib")).collect();
    let bytes: usize = many.iter().map(String::len).sum();
    let long = Command::new("stdspawn").arg("count").args(&many).arg("@link args.rsp").output();
    let want = format!("121 {} @link args.rsp\n", bytes + 14);
    check("a long argument line and an @file word", long.as_ref().is_ok_and(|o| o.status.success() && o.stdout == want.as_bytes()),
          format!("{:?}", long.as_ref().map(|o| (o.status, String::from_utf8_lossy(&o.stdout).into_owned()))));
    let short = Command::new("stdspawn").args(["count", "@a.rsp"]).output();
    check("an @file word alone", short.as_ref().is_ok_and(|o| o.stdout == b"1 6 @a.rsp\n"), format!("{:?}", short.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())));
    let too_long = Command::new("stdspawn").arg("count").arg("x".repeat(70_000)).status();
    check("arguments past 64 KiB are refused", too_long.as_ref().is_err_and(|e| e.raw_os_error() == Some(7)), format!("{too_long:?}"));

    // A large environment (a build tool hands its compiler dozens of variables).
    let mut roomy = Command::new("stdspawn");
    roomy.args(["envlen", "SEXOS_BIG_39"]);
    for i in 0..40 { roomy.env(format!("SEXOS_BIG_{i}"), "v".repeat(700 + i)); }
    let roomy = roomy.output();
    check("a 28 KiB environment", roomy.as_ref().is_ok_and(|o| o.stdout == b"739\n"), format!("{:?}", roomy.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())));

    // A shared folder: another program writes into this run's folder, by this run's names.
    let _ = std::fs::create_dir_all("shared/deep");
    let apart = Command::new("stdhello").args(["put", "apart.txt", "apart"]).status();
    let together = Command::new("stdhello").args(["put", "shared/together.txt", "together"]).share_folder(true).status();
    let below = Command::new("stdhello").args(["put", "below.txt", "below"]).current_dir("shared/deep").share_folder(true).status();
    // The child's own child shares it too: the choice travels in the environment.
    let further = Command::new("stdspawn").args(["relay", "stdhello", "put", "shared/further.txt", "further"]).share_folder(true).status();
    let read = |name: &str| std::fs::read_to_string(name).unwrap_or_else(|e| format!("<{:?}>", e.kind()));
    let seen = [read("apart.txt"), read("shared/together.txt"), read("shared/deep/below.txt"), read("shared/further.txt")];
    check("a folder shared with children", seen == ["<NotFound>", "together", "below", "further"] && [&apart, &together, &below, &further].iter().all(|r| r.as_ref().is_ok_and(|s| s.success())),
          format!("{seen:?} {apart:?} {together:?} {below:?} {further:?}"));

    // A file lock across programs (`File::lock`): another program's lock keeps this one
    // out, and ends when that program does. `stdhello lockhold FILE MARK` takes the lock,
    // names MARK by a rename, waits for MARK.release, and ends without unlocking.
    let locked = (|| -> std::io::Result<String> {
        std::fs::write("shared/lock.txt", "locked")?;
        let mut child = Command::new("stdhello").args(["lockhold", "shared/lock.txt", "shared/held.mark"]).share_folder(true).spawn()?;
        let began = Instant::now();
        while !std::fs::exists("shared/held.mark")? && began.elapsed() < Duration::from_secs(120) { std::thread::sleep(Duration::from_millis(20)); }
        let marked = began.elapsed();
        let f = std::fs::File::open("shared/lock.txt")?;
        let mark = std::fs::read("shared/held.mark");
        // The holder is still running (it waits for the release mark): kept out.
        let tried = f.try_lock();
        let kept_out = mark.as_ref().is_ok_and(|m| m == b"held") && matches!(tried, Err(std::fs::TryLockError::WouldBlock));
        std::fs::write("shared/held.mark.release", "go")?;
        // Waits here until the holder ends (it never unlocks).
        f.lock()?;
        let waited = began.elapsed();
        let ended = child.wait()?;
        Ok(if kept_out && ended.success() { "ok".into() } else { format!("mark={:?} after {marked:?} try_lock={tried:?} locked after {waited:?} child={ended:?}", mark.map(|m| String::from_utf8_lossy(&m).into_owned())) })
    })();
    check("a file lock across programs", locked.as_ref().is_ok_and(|r| r == "ok"), format!("{locked:?}"));

    // More children at once than there are pipe slots or program rows: the starts wait
    // for room, as a parallel build's do.
    let began = Instant::now();
    let crowd: Vec<_> = (0..24).map(|_| Command::new("stdspawn").args(["sleep", "1"]).stdout(Stdio::null()).spawn()).collect();
    let started = crowd.iter().filter(|c| c.is_ok()).count();
    let ended = crowd.into_iter().flatten().map(|mut c| c.wait()).filter(|s| s.as_ref().is_ok_and(|s| s.success())).count();
    check("24 children at once", started == 24 && ended == 24, format!("started={started} ended={ended} in {:?}", began.elapsed()));

    // The environment: the command's own, and this run's handed on.
    let env = Command::new("stdspawn").args(["env", "SEXOS_TEST"]).env("SEXOS_TEST", "bar baz").output();
    check("env", env.as_ref().is_ok_and(|o| o.stdout == b"bar baz\n"), format!("{:?}", env.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())));
    // SAFETY: no other thread reads the environment now.
    unsafe { std::env::set_var("SEXOS_INHERITED", "yes") };
    let inherited = Command::new("stdspawn").args(["envis", "SEXOS_INHERITED", "yes"]).status();
    let cleared = Command::new("stdspawn").args(["envis", "SEXOS_INHERITED", "yes"]).env_clear().status();
    check("env inherited and cleared", inherited.as_ref().is_ok_and(|s| s.success()) && cleared.as_ref().is_ok_and(|s| s.code() == Some(1)), format!("{inherited:?} {cleared:?}"));

    // The working folder: one of this program's own, handed to the child as a grant.
    let made = std::fs::create_dir_all("work").and_then(|_| std::fs::write("work/note.txt", "from the parent"));
    let cwd = Command::new("stdspawn").arg("cwd").current_dir("work").output();
    let want = "@/data/stdspawn/work|from the parent\n";
    check("current_dir", cwd.as_ref().is_ok_and(|o| o.stdout == want.as_bytes()), format!("made={made:?} {:?}", cwd.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())));
    let outside = Command::new("stdspawn").arg("cwd").current_dir("@/data/someone-else").status();
    let missing = Command::new("stdspawn").arg("cwd").current_dir("no-such-folder").status();
    let file = Command::new("stdspawn").arg("cwd").current_dir("work/note.txt").status();
    // Grants are space-separated words: a folder with ` @/ ` in it must not become one.
    let sneaky = std::fs::create_dir_all("x @/ y").and_then(|_| Command::new("stdspawn").arg("cwd").current_dir("x @/ y").status());
    let refused = |r: &std::io::Result<std::process::ExitStatus>| r.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound);
    check("current_dir not held, missing, a file, or with a space", refused(&outside) && refused(&missing) && refused(&file) && refused(&sneaky),
          format!("{outside:?} {missing:?} {file:?} {sneaky:?}"));
    let here = std::env::current_dir();
    let moved = std::env::set_current_dir("work").and_then(|_| std::fs::read_to_string("note.txt"));
    // A child's relative folder starts from this run's working folder.
    let _ = std::fs::create_dir_all("sub").and_then(|_| std::fs::write("sub/note.txt", "in sub"));
    let nested = Command::new("stdspawn").arg("cwd").current_dir("sub").output();
    let back = std::env::set_current_dir("/");
    check("current_dir from the working folder", nested.as_ref().is_ok_and(|o| o.stdout == b"@/data/stdspawn/work/sub|in sub\n"),
          format!("{:?}", nested.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned())));
    check("set_current_dir", here.as_ref().is_ok_and(|p| p.as_os_str() == "/") && moved.as_deref().is_ok_and(|n| n == "from the parent") && back.is_ok(),
          format!("here={here:?} moved={moved:?} back={back:?}"));

    let quiet = Command::new("stdspawn").args(["exit", "4"]).stdout(Stdio::null()).stderr(Stdio::null()).output();
    check("output() with null streams", quiet.as_ref().is_ok_and(|o| o.status.code() == Some(4) && o.stdout.is_empty()), format!("{:?}", quiet.map(|o| o.status)));

    // A run with its own window (it prints nothing, so it never waits to be closed).
    let windowed = Command::new("stdspawn").args(["exit", "3"]).windowed(true).status();
    check("windowed run", windowed.as_ref().is_ok_and(|s| s.code() == Some(3)), format!("{windowed:?}"));

    println!("passed {passed}/{total}");
    sex_std::record(&format!("[stdspawn.{}] passed={passed}/{total}", if passed == total { "ok" } else { "fail" }));
}
