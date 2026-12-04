// SPDX-License-Identifier: GPL-3.0-only
//! Loopback TCP throughput benchmark (`run +net bench tcp`): binds 127.0.0.1:18420 and
//! connects to it inside the same run, streaming 2 MiB in 32 KiB chunks via non-blocking
//! `sex_app::net` calls. Reports cycles/MiB and throughput in MiB/s (scaled x100).
use alloc::vec;
use sex_app::net::{IpAddr, TcpListener, TcpStream};
use sex_app::Window;

const PORT: u16 = 18_420;
const TOTAL_BYTES: usize = 2 * 1024 * 1024;
const CHUNK_BYTES: usize = 32 * 1024;
const TIMEOUT_MS: u64 = 30_000;

fn tsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

pub fn run(window: &mut Window) -> Result<(u64, u64, u64), &'static str> {
    let mut listener = TcpListener::bind(window, PORT).map_err(|_| "tcp bind failed")?;
    let mut client = TcpStream::begin(window, &IpAddr::V4([127, 0, 0, 1]), PORT)
        .map_err(|_| "tcp connect begin failed")?;

    let began = sex_pdx::get_ticks();
    let mut server: Option<TcpStream> = None;
    let mut client_open = false;
    while server.is_none() || !client_open {
        if server.is_none() {
            if let Some(s) = listener.accept(window).map_err(|_| "tcp accept failed")? {
                server = Some(s);
            }
        }
        if !client_open {
            client_open = client.poll_open(window).map_err(|_| "tcp connect failed")?;
        }
        if server.is_none() || !client_open {
            if sex_pdx::get_ticks().saturating_sub(began) > TIMEOUT_MS {
                listener.close(window);
                client.close(window);
                if let Some(s) = server {
                    s.close(window);
                }
                return Err("tcp handshake timeout");
            }
            sex_pdx::sys_yield();
        }
    }
    let mut server = server.unwrap();

    let tx_buf = vec![0xA5u8; CHUNK_BYTES];
    let mut rx_buf = vec![0u8; CHUNK_BYTES];
    let mut sent = 0usize;
    let mut received = 0usize;

    let t0_tsc = tsc();
    let t0_ms = sex_pdx::get_ticks();
    let mut last_progress = t0_ms;

    while received < TOTAL_BYTES {
        let mut progressed = false;
        if sent < TOTAL_BYTES {
            let want = (TOTAL_BYTES - sent).min(CHUNK_BYTES);
            let n = client.write(window, &tx_buf[..want]).map_err(|_| "tcp write failed")?;
            if n > 0 {
                sent += n;
                progressed = true;
            }
        }
        let k = server.read(window, &mut rx_buf).map_err(|_| "tcp read failed")?;
        if k > 0 {
            received += k;
            progressed = true;
        }
        if progressed {
            last_progress = sex_pdx::get_ticks();
        } else {
            if sex_pdx::get_ticks().saturating_sub(last_progress) > TIMEOUT_MS {
                server.close(window);
                client.close(window);
                listener.close(window);
                return Err("tcp transfer stalled");
            }
            sex_pdx::sys_yield();
        }
    }

    let elapsed_cycles = tsc().saturating_sub(t0_tsc);
    let elapsed_ms = sex_pdx::get_ticks().saturating_sub(t0_ms).max(1);

    server.close(window);
    client.close(window);
    listener.close(window);

    let mib = (TOTAL_BYTES / (1024 * 1024)) as u64;
    let cycles_per_mib = elapsed_cycles / mib.max(1);
    // Throughput in MiB/s scaled by 100: (TOTAL_BYTES * 1000 * 100) / (1024 * 1024 * elapsed_ms)
    let mib_s_x100 = (mib * 100_000) / elapsed_ms;

    sex_pdx::serial_record!(
        "[bench] name=tcp_loopback ops={} cycles={} per=MiB",
        mib,
        cycles_per_mib
    );
    sex_pdx::serial_record!(
        "[bench.tcp] bytes={} elapsed_ms={} mib_s_x100={}",
        TOTAL_BYTES,
        elapsed_ms,
        mib_s_x100
    );
    Ok((cycles_per_mib, elapsed_ms, mib_s_x100))
}
