// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_canvas::svg_raster::{arc_to_cubics, parse_svg_path_d, rasterize_svg_path};
use sex_canvas::{Affine2D, Color, FastPath, FillMode, PaintSource, Point2D};
use sex_codecs::mp4_fmp4_demux::{parse_box_header, sample_flags_is_keyframe, Fmp4Demuxer};
use sex_codecs::webcodecs_api::{
    is_supported_audio_codec, is_supported_video_codec, AudioDecoder, AudioDecoderConfig,
    EncodedAudioChunk, EncodedAudioChunkType, EncodedVideoChunk, EncodedVideoChunkType,
    VideoDecoder, VideoDecoderConfig,
};
use sex_web::fetch_streams::{
    is_cors_safelisted_method, is_cors_safelisted_request_header, is_forbidden_method,
    is_forbidden_request_header, is_forbidden_response_header, is_valid_header_name,
    is_valid_header_value, parse_url_origin, AbortController, AbortSignal, HeaderGuard, Headers,
    ReadableStream, WritableStream,
};
use sex_web::websocket_client::{
    base64_encode, compute_sec_websocket_accept, is_valid_wire_close_code, sha1_digest,
    verify_sec_websocket_accept, WsClient, WsFrame, WsOpcode, CLOSE_NORMAL,
};

const MAX_INPUT_LEN: usize = 4096;

#[inline]
fn byte_at(data: &[u8], idx: usize) -> u8 {
    data.get(idx).copied().unwrap_or(0)
}

#[inline]
fn read_u16_le(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([byte_at(data, off), byte_at(data, off + 1)])
}

#[inline]
fn read_u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([
        byte_at(data, off),
        byte_at(data, off + 1),
        byte_at(data, off + 2),
        byte_at(data, off + 3),
    ])
}

fn fuzz_fetch_streams(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    let name_len = usize::from(data[0] % 32).min(data.len().saturating_sub(3));
    let val_len = usize::from(data[1] % 64).min(data.len().saturating_sub(3 + name_len));
    let name_str = String::from_utf8_lossy(&data[3..3 + name_len]);
    let val_str = String::from_utf8_lossy(&data[3 + name_len..3 + name_len + val_len]);

    // 1. Header validation & CORS helpers.
    let _ = is_valid_header_name(&name_str);
    let _ = is_valid_header_value(&val_str);
    let _ = is_forbidden_request_header(&name_str);
    let _ = is_forbidden_response_header(&name_str);
    let _ = is_cors_safelisted_method(&name_str);
    let _ = is_forbidden_method(&name_str);
    let _ = is_cors_safelisted_request_header(&name_str, &val_str);
    let _ = parse_url_origin(&val_str);

    // 2. Headers across all HeaderGuard modes.
    let guard = match data[2] % 5 {
        0 => HeaderGuard::None,
        1 => HeaderGuard::Request,
        2 => HeaderGuard::RequestNoCors,
        3 => HeaderGuard::Response,
        _ => HeaderGuard::Immutable,
    };
    let mut headers = Headers::with_guard(guard);
    let _ = headers.set(&name_str, &val_str);
    let _ = headers.append(&name_str, &val_str);
    let _ = headers.set("X-Fuzz-Header", &val_str);
    let _ = headers.append("Accept", "application/json");
    let _ = headers.get(&name_str);
    let _ = headers.get_all("accept");
    let _ = headers.has(&name_str);
    let _ = headers.len();
    let _ = headers.is_empty();
    let _ = headers.non_safelisted_header_names();
    let _ = headers.requires_cors_preflight(&name_str);
    let _ = headers.iter().count();
    let _ = headers.delete(&name_str);

    // 3. AbortController & AbortSignal composition.
    let ctrl_a = AbortController::new();
    let ctrl_b = AbortController::new();
    let sig_a = ctrl_a.signal();
    let sig_b = ctrl_b.signal();
    let lid = sig_a.add_listener(|_reason| {});
    let _ = sig_a.listener_count();
    let combined = AbortSignal::any(&[sig_a.clone(), sig_b.clone()]);
    if (data[2] & 0x10) != 0 {
        let _ = sig_a.remove_listener(lid);
    }
    if (data[2] & 0x20) != 0 {
        ctrl_a.abort(Some(&val_str));
    } else if (data[2] & 0x40) != 0 {
        ctrl_b.abort(None);
    }
    let _ = (
        ctrl_a.is_aborted(),
        combined.aborted(),
        combined.reason(),
        combined.throw_if_aborted(),
    );
    let already = AbortSignal::already_aborted(&name_str);
    let _ = already.throw_if_aborted();

    // 4. ReadableStream backpressure, tee, pipe_through, pipe_to.
    let hwm = 16 + usize::from(data[0] % 128);
    let (stream, controller) = ReadableStream::with_controller(hwm);
    let payload = &data[3..];
    let chunk_size = 1 + usize::from(data[1] % 32);
    let mut chunks_pushed = 0usize;
    for chunk in payload.chunks(chunk_size).take(12) {
        if controller.enqueue(chunk.to_vec()).is_ok() {
            chunks_pushed += 1;
        }
        let _ = (controller.desired_size(), stream.is_backpressured());
    }

    let (mut branch1, mut branch2) = stream.tee();
    // Enqueue one more chunk after tee() to verify fan-out propagation.
    if chunks_pushed < 12 && !payload.is_empty() {
        let _ = controller.enqueue(payload[..payload.len().min(16)].to_vec());
    }
    if (data[2] & 0x80) != 0 {
        controller.error("fuzz-err");
    } else {
        controller.close();
    }

    // Read branch1 with AbortSignal and pipe_through.
    let _ = branch1.read_with_signal(&combined);
    let transformed = branch1.pipe_through(hwm, |c| Ok(c.iter().map(|b| b ^ 0x5A).collect()));
    if let Ok(mut out_stream) = transformed {
        let _ = out_stream.collect_bytes();
        let _ = out_stream.is_done();
    }

    // Pipe branch2 into a bounded WritableStream.
    let mut dest = WritableStream::new(hwm);
    let _ = branch2.pipe_to(&mut dest, Some(&combined));
}

fn fuzz_websocket_client(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    // 1. Handshake crypto & close-code helpers.
    let _ = sha1_digest(&data[..data.len().min(128)]);
    let key = base64_encode(&data[..data.len().min(16)]);
    let accept = compute_sec_websocket_accept(&key);
    assert!(verify_sec_websocket_accept(&key, &accept));
    let _ = is_valid_wire_close_code(read_u16_le(data, 0));

    // 2. Direct RFC 6455 frame decode + round-trip encode.
    if let Ok(Some((frame, _consumed))) = WsFrame::decode(data, 2048) {
        let _ = frame.encode();
    }

    // 3. WsClient state machine: handshake + fragmented/interleaved server byte feed.
    let seed = u64::from(read_u32_le(data, 0));
    let mut client = WsClient::new(key.clone(), seed).with_max_message_bytes(4096);
    let _ = client.build_handshake_request("example.test", "/ws", &["chat"]);
    let headers = [
        ("Upgrade", "websocket"),
        ("Connection", "Upgrade"),
        ("Sec-WebSocket-Accept", accept.as_str()),
    ];
    if client.accept_handshake(101, &headers).is_ok() {
        // Feed fuzz bytes in small variable chunks to exercise partial header & reassembly paths.
        let step = 1 + usize::from(data[0] % 24);
        for chunk in data[1..].chunks(step).take(64) {
            if client.feed_server_bytes(chunk).is_err() {
                break;
            }
            let _ = client.drain_outbound();
        }
        let _ = client.send_text("ping");
        let _ = client.send_binary(&data[..data.len().min(32)]);
        let _ = client.send_ping(&data[..data.len().min(16)]);
        let _ = client.send_pong(&data[..data.len().min(16)]);
        let _ = client.initiate_close(CLOSE_NORMAL, "done");
        let _ = (client.state(), client.close_code(), client.close_reason());
    }

    // 4. Also exercise single-shot feed with an unmasked constructed frame prefix.
    let mut client2 = WsClient::new(key, seed ^ 0x55AA).with_max_message_bytes(4096);
    if client2.accept_handshake(101, &headers).is_ok() {
        let _ = client2.feed_server_bytes(data);
        let _ = client2.encode_client_frame(WsOpcode::Binary, true, &data[..data.len().min(16)]);
    }
}

fn fuzz_fmp4_and_webcodecs(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    // 1. Box header & sample flags helpers.
    let _ = parse_box_header(data);
    let _ = sample_flags_is_keyframe(read_u32_le(data, 0));

    // 2. Streaming fMP4 demuxer with bounded memory & trun sample caps.
    let mut demuxer = Fmp4Demuxer::with_limits(8192, 256);
    let split = 1 + usize::from(data[0]) % data.len().max(1);
    let _ = demuxer.push(&data[..split.min(data.len())]);
    if split < data.len() {
        let _ = demuxer.push(&data[split..]);
    }
    let _ = demuxer.finish();
    let _ = (
        demuxer.ftyp(),
        demuxer.movie_header(),
        demuxer.tracks().len(),
        demuxer.has_init_segment(),
        demuxer.pending_sample_count(),
        demuxer.buffered_bytes(),
    );
    let samples = demuxer.drain_samples();

    // 3. WebCodecs VideoDecoder.
    let video_codecs = [
        "av01.0.04M.08",
        "vp09.00.10.08",
        "avc1.64001f",
        "hev1.1.6.L93.B0",
        "unknown-codec",
    ];
    let v_codec = video_codecs[usize::from(data[0]) % video_codecs.len()];
    let _ = is_supported_video_codec(v_codec);
    let width = 1 + u32::from(data[1] % 64);
    let height = 1 + u32::from(data[2] % 64);
    let mut vcfg = VideoDecoderConfig::new(v_codec, width, height);
    vcfg.reorder_window = usize::from(data[3] % 5);
    vcfg.max_decode_queue_size = 1 + usize::from(data[1] % 8);
    if (data[0] & 0x80) != 0 {
        vcfg.description = Some(data[..data.len().min(32)].to_vec());
    }

    let mut vdec = VideoDecoder::new();
    if vdec.configure(vcfg).is_ok() {
        for s in samples.iter().take(8) {
            let chunk = EncodedVideoChunk::from_media_sample(s);
            let _ = vdec.decode(chunk);
        }
        // Synthesize up to 6 chunks directly from fuzz bytes.
        for i in 0..6usize {
            let off = 4 + i * 16;
            if off >= data.len() {
                break;
            }
            let end = (off + 16).min(data.len());
            let chunk = EncodedVideoChunk {
                chunk_type: if i == 0 || (byte_at(data, off) & 1) == 0 {
                    EncodedVideoChunkType::Key
                } else {
                    EncodedVideoChunkType::Delta
                },
                timestamp_us: i64::from(read_u16_le(data, off)) * 1000,
                duration_us: Some(33_333),
                data: data[off..end].to_vec(),
            };
            let _ = vdec.decode(chunk);
            if let Ok(Some(mut frame)) = vdec.step() {
                frame.close();
            }
        }
        let _ = vdec.decode_pending();
        if let Some(mut f) = vdec.pop_frame() {
            f.close();
        }
        for mut f in vdec.drain_frames() {
            f.close();
        }
        if let Ok(flushed) = vdec.flush() {
            for mut f in flushed {
                f.close();
            }
        }
        let _ = vdec.reset();
    }
    vdec.close();

    // 4. WebCodecs AudioDecoder.
    let audio_codecs = ["opus", "mp4a.40.2", "flac", "invalid-audio"];
    let a_codec = audio_codecs[usize::from(data[1]) % audio_codecs.len()];
    let _ = is_supported_audio_codec(a_codec);
    let sample_rate = match data[2] % 4 {
        0 => 48_000,
        1 => 44_100,
        2 => 16_000,
        _ => 0,
    };
    let channels = u16::from(data[3] % 4);
    let mut acfg = AudioDecoderConfig::new(a_codec, sample_rate, channels);
    acfg.max_decode_queue_size = 1 + usize::from(data[2] % 8);

    let mut adec = AudioDecoder::new();
    if adec.configure(acfg).is_ok() {
        for s in samples.iter().take(4) {
            let chunk = EncodedAudioChunk::from_media_sample(s);
            let _ = adec.decode(chunk);
        }
        for i in 0..4usize {
            let off = 4 + i * 16;
            if off >= data.len() {
                break;
            }
            let end = (off + 16).min(data.len());
            let chunk = EncodedAudioChunk {
                chunk_type: if i == 0 {
                    EncodedAudioChunkType::Key
                } else {
                    EncodedAudioChunkType::Delta
                },
                timestamp_us: i64::from(read_u16_le(data, off)) * 1000,
                duration_us: Some(20_000),
                data: data[off..end].to_vec(),
            };
            let _ = adec.decode(chunk);
            if let Ok(Some(mut audio)) = adec.step() {
                audio.close();
            }
        }
        if let Ok(flushed) = adec.flush() {
            for mut a in flushed {
                a.close();
            }
        }
        let _ = adec.reset();
    }
    adec.close();
}

fn fuzz_svg_raster(data: &[u8]) {
    if data.is_empty() {
        return;
    }

    let path_str = String::from_utf8_lossy(&data[..data.len().min(512)]);
    let _ = parse_svg_path_d(&path_str);

    // Rasterize into a small 32x32 buffer so runtime stays fast under libFuzzer.
    let mut pixels = [0u32; 32 * 32];
    let mode = if (data[0] & 0x01) != 0 {
        FillMode::EvenOdd
    } else {
        FillMode::NonZero
    };
    let color = Color::rgba(
        byte_at(data, 1),
        byte_at(data, 2),
        byte_at(data, 3),
        0xFF,
    );
    let _ = rasterize_svg_path(
        &mut pixels,
        32,
        32,
        &path_str,
        &Affine2D::identity(),
        mode,
        PaintSource::Solid(color),
    );

    // Also exercise arc_to_cubics with bounded finite parameters.
    if data.len() >= 8 {
        let x1 = f32::from(data[0] as i8) * 0.5;
        let y1 = f32::from(data[1] as i8) * 0.5;
        let rx = f32::from(data[2]) * 0.25;
        let ry = f32::from(data[3]) * 0.25;
        let x_rot = f32::from(data[4]) * 1.5;
        let large_arc = (data[5] & 1) != 0;
        let sweep = (data[5] & 2) != 0;
        let x2 = f32::from(data[6] as i8) * 0.5;
        let y2 = f32::from(data[7] as i8) * 0.5;
        let mut arc_path = FastPath::new();
        arc_path.move_to(x1, y1);
        arc_to_cubics(
            Point2D { x: x1, y: y1 },
            rx,
            ry,
            x_rot,
            large_arc,
            sweep,
            Point2D { x: x2, y: y2 },
            &mut arc_path,
        );
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0] & 0x03;
    let body = &data[1..];
    match mode {
        0 => fuzz_fetch_streams(body),
        1 => fuzz_websocket_client(body),
        2 => fuzz_fmp4_and_webcodecs(body),
        _ => {
            fuzz_svg_raster(body);
            fuzz_fetch_streams(body);
            fuzz_websocket_client(body);
            fuzz_fmp4_and_webcodecs(body);
        }
    }
});
