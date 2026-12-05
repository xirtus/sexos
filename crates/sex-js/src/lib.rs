// SPDX-License-Identifier: GPL-3.0-only
//! JavaScript for web pages. The engine is QuickJS-NG (MIT), compiled to WebAssembly
//! (`quickjs.wasm`, built by `scripts/build_quickjs_wasm.sh` from `guest/sexjs.c`) and
//! run on wasmi, so scripts are confined by the interpreter: they reach nothing but
//! their own linear memory and the page operations below. That also keeps every
//! floating point operation in software, which suits soft-float SexOS programs.
//!
//! The guest exposes one native function, `__host(op, ...strings)`. `prelude.js` builds
//! the DOM API (`document`, elements, events, timers, `console`) on top of it, and a
//! [`Page`] answers each operation. [`Document`] is the [`Page`] for a
//! [`sex_html::dom::Dom`].
#![no_std]
extern crate alloc;

#[cfg(feature = "baseline-jit")]
pub mod baseline;
pub mod capture;
pub mod recorder;
pub mod code_cache;
pub mod collections_proxy;
pub mod document;
pub mod es2022_compiler;
pub mod es2024_parser;
pub mod es_modules;
pub mod es_stdlib;
pub mod event_loop_timers;
pub mod fast_vm;
pub mod generational_gc;
pub mod idb_store;
pub mod promise_microtask;
pub mod regexp_engine;
pub mod shape_ic;
pub mod storage;
pub mod string_intern;
pub mod tier2_ssa_jit;
pub mod typed_array_fast;
pub mod wasm_js_bridge;
pub mod webcrypto_subtle;
pub mod webgl;
mod wasm;
mod worker;
#[cfg(sexjs_native)]
mod native;
pub use document::{ClassicScript, Document, FetchAsk, HistoryRequest, PageHistory, WsAsk};
pub use capture::{Capture, CaptureAsk, Decision};
pub use recorder::Recorders;
pub use code_cache::CodeCache;
pub use collections_proxy::{
    same_value_zero, DateTimeParts, DateTimeStyle, IntlDateTimeFormat, IntlNumberFormat, JsMap,
    JsProxy, JsSet, JsWeakMap, NumberStyle, ProxyError, ProxyHandler, ProxyTarget, Reflect,
    RevokeHandle,
};
pub use es2022_compiler::{
    execute_chunk_with_exceptions, ClassDescriptor, CompileError, CompiledChunk, Es2022Compiler,
    ExceptionHandler, ExecOutcome, GeneratorResult, GeneratorState, GeneratorStatus, ThrowSite,
    UpvalueDesc, YieldSite,
};
pub use es_modules::{
    BindingValue, ExportBinding, ExportKind, ImportKind, ImportMap, ImportSpec, LiveBindingStore,
    ModuleError, ModuleGraph, ModuleId, ModuleRecord, ResolvedBinding,
};
pub use fast_vm::{
    FastFunction, FastOp, FastVm, FuncId, IcSlot, Reg, RegexIdx, VmConfig, VmError, VmMetrics,
    VmValue,
};
pub use generational_gc::{
    GcColor, GcConfig, GcRef, GcStats, GenGcHeap, Generation, MajorPhase,
};
pub use idb_store::{
    IdbDatabase, IdbEngine, IdbError, IdbKey, IdbRecord, IndexSpec, KeyRange, ObjectStore,
    ObjectStoreOptions, SecondaryIndex, Transaction, TransactionMode,
};
pub use promise_microtask::{
    AsyncPoll, AsyncTaskRunner, MicrotaskQueue, Promise, PromiseId, PromiseRuntime, PromiseState,
    PromiseValue, ReactionResult, SettledStatus,
};
pub use regexp_engine::{RegExp, RegExpError, RegExpFlags, RegExpMatch};
pub use shape_ic::{PropertyIc, ShapeId, ShapeTable, SlotIdx, SlotObject};
pub use string_intern::{InternStats, InternedStr, StringInterner};
pub use typed_array_fast::{TypedArrayError, TypedArrayKind, TypedSlice, TypedSliceMut};

use alloc::{format, string::String, vec::Vec};
use wasmi::{Caller, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

/// The engine, as built by `scripts/build_quickjs_wasm.sh`.
pub static QUICKJS_WASM: &[u8] = include_bytes!("../quickjs.wasm");
/// The DOM and browser API, written in JavaScript over `__host`.
pub static PRELUDE: &str = concat!(include_str!("prelude.js"), "\n", include_str!("indexeddb.js"), "\n", include_str!("extensions.js"));

/// A prelude.js given at run time (Kaleidoscope's test builds read one from disk) in
/// place of the built-in one, so a DOM fix can be tried on a machine without a rebuild.
static PRELUDE_OVERRIDE: core::sync::atomic::AtomicPtr<String> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// Uses `prelude_js` instead of the built-in prelude.js for every engine started after
/// this (indexeddb.js and extensions.js stay the built-in ones).
pub fn set_prelude_js(prelude_js: &str) {
    let full = format!("{prelude_js}\n{}\n{}", include_str!("indexeddb.js"), include_str!("extensions.js"));
    let leaked: &'static mut String = alloc::boxed::Box::leak(alloc::boxed::Box::new(full));
    PRELUDE_OVERRIDE.store(leaked, core::sync::atomic::Ordering::SeqCst);
}

fn prelude() -> &'static str {
    let p = PRELUDE_OVERRIDE.load(core::sync::atomic::Ordering::SeqCst);
    // SAFETY: set only from a leaked Box that is never freed.
    if p.is_null() { PRELUDE } else { unsafe { (*p).as_str() } }
}

/// Page operations, `__host`'s first argument. Node ids travel as decimal strings.
pub mod op {
    /// Page-owned WebAssembly modules, instances and cooperative import callbacks.
    pub const WASM: u32 = 94;
    pub const WORKER: u32 = 96;
    /// (level 0..=2, text): console output.
    pub const LOG: u32 = 1;
    pub const BY_ID: u32 = 2;
    /// (root, selector, all): matching element ids joined by commas.
    pub const QUERY: u32 = 3;
    /// (node): "type,TAG" with DOM node types 1, 3 and 9.
    pub const INFO: u32 = 4;
    pub const GET_ATTR: u32 = 5;
    pub const SET_ATTR: u32 = 6;
    pub const REMOVE_ATTR: u32 = 7;
    pub const GET_TEXT: u32 = 8;
    pub const SET_TEXT: u32 = 9;
    /// (node, outer "1" or "0").
    pub const GET_HTML: u32 = 10;
    pub const SET_HTML: u32 = 11;
    pub const CREATE_ELEMENT: u32 = 12;
    pub const CREATE_TEXT: u32 = 13;
    /// (parent, child, before or "").
    pub const INSERT: u32 = 14;
    pub const DETACH: u32 = 15;
    pub const PARENT: u32 = 16;
    pub const CHILDREN: u32 = 17;
    /// (node): attribute names joined by newlines.
    pub const ATTR_NAMES: u32 = 18;
    /// (): "width,height" of the viewport.
    pub const VIEWPORT: u32 = 19;
    /// (url): go to another page once the script returns.
    pub const NAVIGATE: u32 = 20;
    /// (node): the element now has a click listener.
    pub const CLICKABLE: u32 = 21;
    /// (node): "x,y,w,h" of its box in the last layout.
    pub const RECT: u32 = 22;
    /// (): the page's address.
    pub const LOCATION: u32 = 23;
    /// (canvas, commands): Canvas 2D drawing, queued for the browser to run.
    pub const CANVAS: u32 = 24;
    /// (css font, text): width in pixels.
    pub const MEASURE: u32 = 25;
    /// (x, y in page pixels): the deepest laid-out element there, or nothing.
    pub const HIT: u32 = 26;
    /// (control): its current value; (control, text): sets it.
    pub const VALUE: u32 = 27;
    /// (control, caret in characters): focuses a text control and places its caret;
    /// (): no text control has focus.
    pub const CARET: u32 = 28;
    /// (document/shadow root, CSS text): replace its adopted constructed sheets.
    pub const ADOPTED_STYLES: u32 = 35;
    /// (element, selector): match only this element; no subtree enumeration.
    pub const MATCHES: u32 = 36;
    /// (node): whether the bounded ancestor walk reaches SVG before foreignObject.
    pub const SVG_CONTEXT: u32 = 37;
    /// (node, other): `compareDocumentPosition` bits of other relative to node, in one
    /// call instead of listing the whole document (jQuery sorts every result with it).
    pub const POSITION: u32 = 38;
    /// Read or request browser session-history changes.
    pub const HISTORY: u32 = 43;
    /// (video or audio element, verb, argument): play, pause, seek SECONDS, load,
    /// volume 0..1, muted 0/1, loop 0/1; queued for the browser. The browser answers
    /// with `media` dispatches carrying the element's state and its events.
    pub const MEDIA: u32 = 48;
    /// (video or audio element, SourceBuffer index, bytes): a Media Source append.
    /// The browser answers `mse\tNODE\tINDEX\tOK\tRANGES` once it has taken them.
    pub const MEDIA_APPEND: u32 = 70;
    /// (stage, detail): bounded browser-internal milestones in the JS-to-MSE path.
    pub const MSE_TRACE: u32 = 92;
    /// Synchronous Canvas2D pixel writes, reads and texture-source snapshots.
    pub const CANVAS_PIXELS: u32 = 93;
    /// (base, specifier): the module's address (asked by the engine, not the prelude).
    pub const MODULE_RESOLVE: u32 = 29;
    /// (address): the module's source, or nothing when the browser has not loaded it.
    pub const MODULE_SOURCE: u32 = 30;
    /// WebGL batch for canvas NODE: commands, then the batch's bytes (an ArrayBuffer).
    pub const GL: u32 = 64;
    /// WebGL query for canvas NODE: what, then its arguments; answers text or bytes.
    pub const GL_QUERY: u32 = 65;
    /// (url): asks the browser to load it; answers the request's id. The browser loads it
    /// once the script returns and dispatches `fetched\tID\tSTATUS\tLENGTH` (status 0:
    /// it could not be loaded).
    /// Arguments after the url (all optional): method, request headers as
    /// `name: value` lines, and the body's bytes.
    pub const FETCH: u32 = 66;
    /// (connected classic script node): queue a resource for host evaluation.
    /// Its body never enters the page-readable fetch response store.
    pub const CLASSIC_SCRIPT: u32 = 71;
    /// (source URL): trusted host provenance, "1" for opaque/unknown, else "0".
    pub const SOURCE_MUTED: u32 = 72;
    /// (id): the loaded bytes, once (text or, with bit 16, an ArrayBuffer).
    pub const FETCH_BODY: u32 = 67;
    /// Drop a pending request or stop receiving its response body.
    pub const FETCH_ABORT: u32 = 97;
    /// (id): the reply's final address, a newline, then its headers as `name: value`
    /// lines (Set-Cookie left out).
    pub const FETCH_HEAD: u32 = 68;
    /// (): what `document.cookie` reads; (text): a `document.cookie = text` assignment.
    pub const COOKIE: u32 = 69;
    /// (): `document.referrer`, a tab, then the origin of the page around this one
    /// (empty for a top-level page).
    pub const FRAME: u32 = 31;
    /// (to, data as JSON, target origin): a `postMessage` to the page around this one
    /// (to -1) or into iframe element `to`. The browser delivers it as
    /// `message\tFROM\tORIGIN\tDATA` (FROM `parent`, or the iframe element it came from).
    pub const POST_MESSAGE: u32 = 32;
    /// `localStorage` of the page's origin: (verb, key, value) with verb `get`, `set`
    /// (answers `!` over the quota), `remove`, `clear`, `len` or `key` (key = index).
    /// Nothing answers when the page has no lasting storage (not an http(s) page).
    pub const STORAGE: u32 = 33;
    /// WebSocket: (`open`, url, protocols comma-separated) answers the socket's id;
    /// (`send`, id, `t` or `b`, bytes); (`close`, id, code, reason). The browser
    /// connects after the script returns and dispatches `ws\tID\topen\tPROTOCOL`,
    /// `ws\tID\tmessage\tt|b` (then [`WS_TAKE`] has the bytes), `ws\tID\terror` and
    /// `ws\tID\tclose\tCODE\tCLEAN\tREASON`.
    pub const WS: u32 = 73;
    /// IndexedDB databases of the page's origin, each kept whole: (`load`, name) its
    /// saved form; (`save`, name, text) answers `!` over the quota; (`delete`, name);
    /// (`list`) the names, one per line. Nothing answers without lasting storage.
    pub const IDB: u32 = 34;
    /// Browser extensions (Kaleidoscope's `chrome.*`): (`key`) the secret that lets
    /// extension code reach this, once, then nothing; (`tab`) the shown tab as JSON; (`post`, JSON) a message for the
    /// browser to route (it delivers answers and events as `ext\tJSON`); (`store`, id,
    /// verb, key, value) the extension's own storage, verb `get`, `set` (answers `!`
    /// over the quota), `remove` or `keys` (the keys starting with `key`, that part cut,
    /// one per line).
    pub const EXTENSION: u32 = 39;
    /// Camera and microphone (`navigator.mediaDevices`), by verb: (`secure`) `1` when
    /// the page may ask at all; (`ask`, id, audio 0/1, video 0/1, audio device, video
    /// device) a `getUserMedia` call, which the browser answers with
    /// `capture\tID\tRESULT\tAUDIO_LABEL\tAUDIO_ID\tVIDEO_LABEL\tVIDEO_ID\tW\tH\tFPS`,
    /// RESULT `ok`, `denied`, `none` or `busy`; (`display`, id) a `getDisplayMedia`
    /// call, which the Shell asks the person about and the browser answers the same
    /// way, with `\tSURFACE` (`monitor` or `window`) after FPS and `screen` as the
    /// video id; (`use`, audio 0/1, video 0/1, screen 0/1) which kinds the page's live
    /// tracks still use, so the browser can let the others go; (`devices`) the
    /// `enumerateDevices` lines; (`state`, `camera` or `microphone`) the permission
    /// state. The browser also dispatches `capturegone\tKIND` (KIND `audio`, `video` or
    /// `screen`) when a device stops (unplugged, the person took it back, or stopped
    /// sharing), `capturemute\tKIND\t0|1`, and `devicechange`.
    pub const CAPTURE: u32 = 40;
    /// WebRTC peer connections (`RTCPeerConnection`), run by the browser (sex-rtc): (`new`,
    /// ICE servers as `url\tusername\tcredential` lines, `all` or `relay`) answers
    /// `{"id":N,...}`; then (verb, id, ...) with verb `offer`, `answer`, `local`/`remote`
    /// (type, sdp; an empty sdp is made by the browser), `addtrack`/`addtransceiver`
    /// (kind, direction, source, stream ids, track id, encodings), `removetrack`,
    /// `direction`, `stop`, `prefs`, `replace`, `params` (transceiver, ...), `candidate`
    /// (line, mid), `desc`, `stats`, `close`, `restart`. Answers JSON with the peer's
    /// `state`, or `!Name\tmessage` for an error. The browser dispatches
    /// `rtc\tID\tcandidate\tMID\tLINE` (empty LINE: gathering done), `rtc\tID\tgathering|ice|connection\tSTATE`
    /// and `rtc\tID\tunmute\tTRANSCEIVER`. A remote track's pictures are the live source `rtc:ID:N`.
    pub const RTC: u32 = 42;
    /// Web Audio (`AudioContext` and its nodes): a text verb of
    /// `sex_webaudio::Hub::call` (new, node, connect, connectparam, disconnect, param,
    /// get, set, start, stop, state, time, reduction). The graph runs in the browser;
    /// it dispatches `audio\tended\tCTX\tNODE` when a source node finishes.
    pub const AUDIO: u32 = 41;
    /// Web Audio's bytes (`sex_webaudio::Hub::call_bytes`): analyser data, buffers,
    /// periodic waves, filter responses, offline renders and `decodeAudioData`.
    pub const AUDIO_DATA: u32 = 77;
    /// (id): the oldest message not yet taken (text, or with bit 16 an ArrayBuffer).
    pub const WS_TAKE: u32 = 74;
    /// (name, source, kind+provenance): compiled bytecode for it, if the browser's code
    /// cache has it; empty asks the engine to send it (CODE_PUT) once compiled. Engine
    /// glue only, never page script; see [`crate::CodeCache`].
    pub const CODE_GET: u32 = 75;
    /// (bytecode): the answer to the last CODE_GET that came back empty.
    pub const CODE_PUT: u32 = 76;
    /// `MediaRecorder`, by verb (see [`crate::recorder`]): (`type`, mime) `1` when the
    /// browser records it; (`start`, id, video source, sound source, mime, video bits/s,
    /// sound bits/s, timeslice ms, fps) the type it writes, or nothing when it cannot;
    /// (`sources`, id, video, sound) the tracks changed; (`pause` | `resume` | `data` |
    /// `stop`, id); (`take`, id) the oldest recorded piece (bytes). The browser
    /// dispatches `recorder\tID\tstart`, `recorder\tID\tdata\tBYTES` (a piece to take),
    /// `recorder\tID\terror\tNAME` and `recorder\tID\tstop` (after the last piece).
    pub const RECORDER: u32 = 80;
    /// (src): load the picture an `<img>` not in the document asks for (`new Image()`);
    /// pictures in the document are found by the browser itself. The browser then
    /// dispatches `pictures\n` + one `SRC\tOK\tWIDTH\tHEIGHT` line per picture that
    /// landed or failed, and their elements hear `load` or `error`.
    pub const PICTURE: u32 = 81;
}

/// What scripts act on. A `None` result is JavaScript `null`.
pub trait Page {
    /// Synchronizes an existing QuickJS ArrayBuffer with this realm's sole
    /// exported Wasm memory. Both stores retain ownership of their bytes.
    fn sync_wasm_memory(&mut self, _world: u8, _id: u32, _bytes: &mut [u8], _write: bool) -> bool { false }
    fn call(&mut self, op: u32, args: &[&str]) -> Option<String>;
    /// Ops from [`BYTE_OPS`] up take raw byte arguments (ArrayBuffers) and may answer
    /// with bytes (an ArrayBuffer when the script asks for one).
    fn call_bytes(&mut self, op: u32, args: &[&[u8]]) -> Option<Vec<u8>> { let _ = (op, args); None }
    /// Nanoseconds on a monotonic clock, for `Date.now`, timers and the time budget.
    fn now_ns(&mut self) -> u64;
    /// Unix epoch nanoseconds for CLOCK_REALTIME. Deterministic harnesses can use their own clock.
    fn realtime_ns(&mut self) -> u64 { self.now_ns() }
    /// The clock that `jit-profile` attributions use: [`Page::now_ns`] unless the page
    /// has a separate one (a replay benchmark keeps page time virtual but profiles in
    /// real time).
    fn profile_ns(&mut self) -> u64 { self.now_ns() }
    /// Module addresses the engine asked for ([`op::MODULE_SOURCE`]) and did not get,
    /// since the last call.
    fn take_wanted_modules(&mut self) -> Vec<String> { Vec::new() }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Largest linear memory for the engine, in bytes.
    pub memory_bytes: usize,
    /// QuickJS heap limit, inside that memory.
    pub heap_bytes: usize,
    /// Longest a single script or event handler may run before it is stopped.
    pub budget_ms: u32,
    /// Longest a page's own script (`eval`) may run: loading a large library on a slow
    /// machine takes far longer than any event handler should.
    pub load_budget_ms: u32,
}
impl Default for Limits {
    // Libraries like three.js take about a second to load on a fast host and need room
    // for their scenes (a whole game, such as a Quake port with its data, needs most of a
    // gigabyte); memory grows only as it is used. Browsers let a script run for about
    // ten seconds before they ask.
    fn default() -> Self { Self { memory_bytes: 1 << 30, heap_bytes: 960 << 20, budget_ms: 10_000, load_budget_ms: 120_000 } }
}

/// The first op whose arguments are bytes rather than text.
pub const BYTE_OPS: u32 = 64;

/// Engine ops, answered here for every page: UTF-8 bytes to text (`TextDecoder`,
/// `Response.text()`) and text to UTF-8 bytes (`TextEncoder`). Done byte by byte in
/// script they took seconds on a large response.
pub const OP_UTF8_DECODE: u32 = 90;
pub const OP_UTF8_ENCODE: u32 = 91;
const OP_BASE64_DECODE: u32 = 95;
const OP_BITMAP_DECODE: u32 = 100;
const OP_DECOMPRESS: u32 = 101;

/// Forgiving base64 with the URL-safe aliases historically accepted by atob.
pub fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut acc = 0u16;
    let mut bits = 0;
    let mut padding = 0;
    for &byte in input {
        let value = match byte {
            b' ' | b'\t' | b'\n' | b'\r' | 12 => continue,
            b'=' if padding < 2 => { padding += 1; continue; }
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        if padding != 0 { return None; }
        acc = (acc << 6) | u16::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    match (bits, padding) {
        (0 | 2 | 4, 0) | (2, 1) | (4, 2) => Some(out),
        _ => None,
    }
}

/// A width/height prefix followed by straight RGBA8 in scanline order.
fn decode_bitmap(encoded: &[u8]) -> Option<Vec<u8>> {
    let limit = sex_image::Limits {
        max_width: 4096,
        max_height: 4096,
        max_pixels: 8 << 20,
        ..sex_image::Limits::PHOTO
    };
    let src = sex_image::decode(encoded, &limit).ok()?;
    let mut bytes = Vec::with_capacity(8 + src.pixels.len() * 4);
    bytes.extend_from_slice(&(src.width as u32).to_le_bytes());
    bytes.extend_from_slice(&(src.height as u32).to_le_bytes());
    for pixel in src.pixels {
        bytes.extend_from_slice(&pixel.rotate_left(8).to_be_bytes());
    }
    Some(bytes)
}

/// The engine's own ops; `None` when `op` is the page's.
fn engine_op(op: u32, args: &[&[u8]]) -> Option<Option<Vec<u8>>> {
    match op {
        OP_DECOMPRESS => Some(args.first().and_then(|b| core::str::from_utf8(b).ok()).and_then(|format| {
            let input = *args.get(1)?;
            if input.len() > 32 << 20 { return None; }
            sex_fetch::decompress(format, input, 64 << 20).ok()
        })),
        OP_BITMAP_DECODE => Some(args.first().and_then(|source| decode_bitmap(source))),
        OP_BASE64_DECODE => Some(decode_base64(args.first().copied().unwrap_or(b""))),
        // Invalid sequences become U+FFFD, as TextDecoder's replacement mode does.
        OP_UTF8_DECODE => Some(Some(String::from_utf8_lossy(args.first().copied().unwrap_or(b"")).into_owned().into_bytes())),
        // The engine hands text over as WTF-8: a lone surrogate (ED A0..BF xx) becomes U+FFFD.
        OP_UTF8_ENCODE => {
            let b = args.first().copied().unwrap_or(b"");
            let mut out = Vec::with_capacity(b.len());
            let mut i = 0;
            while i < b.len() {
                if b[i] == 0xED && i + 2 < b.len() && b[i + 1] >= 0xA0 {
                    out.extend_from_slice("\u{FFFD}".as_bytes()); i += 3;
                } else { out.push(b[i]); i += 1; }
            }
            Some(Some(out))
        }
        _ => None,
    }
}

/// Opt-in elapsed-time attribution. Slot 127 collects unknown operations.
/// This is wall time, including preemption, not a CPU sampling profile.
#[cfg(feature = "jit-profile")]
#[derive(Clone, Copy)]
pub struct ExecutionProfile {
    pub calls: [u64; 128],
    pub host_ns: [u64; 128],
    pub jit_calls: u64,
    pub jit_ns: u64,
}
#[cfg(feature = "jit-profile")]
impl Default for ExecutionProfile {
    fn default() -> Self { Self { calls: [0; 128], host_ns: [0; 128], jit_calls: 0, jit_ns: 0 } }
}
#[cfg(feature = "jit-profile")]
impl ExecutionProfile {
    fn host(&mut self, op: u32, ns: u64) {
        let i = (op as usize).min(127);
        self.calls[i] = self.calls[i].saturating_add(1);
        self.host_ns[i] = self.host_ns[i].saturating_add(ns);
    }
    fn jit(&mut self, ns: u64) { self.jit_calls = self.jit_calls.saturating_add(1); self.jit_ns = self.jit_ns.saturating_add(ns); }
}

struct State<P> {
    #[cfg(feature = "jit-profile")]
    profile: ExecutionProfile,
    page: P,
    result: Vec<u8>,
    limits: StoreLimits,
    #[cfg(feature = "baseline-jit")]
    jit: baseline::Jit,
}

/// One page's script engine.
pub struct Script<P: Page + 'static> {
    vm: Vm<P>,
    /// The isolated worlds made so far (bit per world; world 0 always is).
    worlds: u16,
    budget_ms: i32,
    load_budget_ms: i32,
    #[cfg(feature = "baseline-jit")]
    execution_ns: u64,
}

/// The engine's two tiers: machine code (`cfg(sexjs_native)`, see build.rs) or the
/// wasmi interpreter. Both run the same quickjs.wasm guest.
enum Vm<P: Page + 'static> {
    Wasmi(Wasmi<P>),
    #[cfg(sexjs_native)]
    Native(native::Native<P>),
}

struct Wasmi<P: Page + 'static> {
    store: Store<State<P>>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    free: TypedFunc<i32, ()>,
    eval: TypedFunc<(i32, i32, i32, i32, i32, i32), i32>,
    module: TypedFunc<(i32, i32, i32, i32, i32, i32), i32>,
    ready: TypedFunc<i32, i32>,
    dispatch: TypedFunc<(i32, i32, i32, i32), i32>,
    world: TypedFunc<i32, i32>,
    #[cfg(feature = "baseline-jit")]
    own_cache_stats: Option<TypedFunc<(), i32>>,
}

fn trapped(x: wasmi::Error) -> Error { Error::Trapped(format!("{x}")) }

impl<P: Page + 'static> Vm<P> {
    fn page(&self) -> &P { match self { Vm::Wasmi(w) => &w.store.data().page, #[cfg(sexjs_native)] Vm::Native(n) => n.page() } }
    fn page_mut(&mut self) -> &mut P { match self { Vm::Wasmi(w) => &mut w.store.data_mut().page, #[cfg(sexjs_native)] Vm::Native(n) => n.page_mut() } }
    fn alloc(&mut self, n: i32) -> Result<i32, Error> { match self { Vm::Wasmi(w) => w.alloc.call(&mut w.store, n).map_err(trapped), #[cfg(sexjs_native)] Vm::Native(v) => v.alloc(n) } }
    fn free(&mut self, p: i32) { match self { Vm::Wasmi(w) => { let _ = w.free.call(&mut w.store, p); } #[cfg(sexjs_native)] Vm::Native(v) => v.free(p) } }
    fn write(&mut self, at: usize, bytes: &[u8]) -> Result<(), Error> {
        match self {
            Vm::Wasmi(w) => w.memory.write(&mut w.store, at, bytes).map_err(|_| Error::Trapped(String::from("write"))),
            #[cfg(sexjs_native)]
            Vm::Native(v) => v.write(at, bytes),
        }
    }
    fn eval(&mut self, a: (i32, i32, i32, i32, i32, i32)) -> Result<i32, Error> { match self { Vm::Wasmi(w) => w.eval.call(&mut w.store, a).map_err(trapped), #[cfg(sexjs_native)] Vm::Native(v) => v.eval(a) } }
    fn module(&mut self, a: (i32, i32, i32, i32, i32, i32)) -> Result<i32, Error> { match self { Vm::Wasmi(w) => w.module.call(&mut w.store, a).map_err(trapped), #[cfg(sexjs_native)] Vm::Native(v) => v.module(a) } }
    fn ready(&mut self, a: i32) -> Result<i32, Error> { match self { Vm::Wasmi(w) => w.ready.call(&mut w.store, a).map_err(trapped), #[cfg(sexjs_native)] Vm::Native(v) => v.ready(a) } }
    fn dispatch(&mut self, a: (i32, i32, i32, i32)) -> Result<i32, Error> { match self { Vm::Wasmi(w) => w.dispatch.call(&mut w.store, a).map_err(trapped), #[cfg(sexjs_native)] Vm::Native(v) => v.dispatch(a) } }
    fn world(&mut self, a: i32) -> Result<i32, Error> { match self { Vm::Wasmi(w) => w.world.call(&mut w.store, a).map_err(trapped), #[cfg(sexjs_native)] Vm::Native(v) => v.world(a) } }
    fn memory_bytes(&self) -> usize { match self { Vm::Wasmi(w) => w.memory.data(&w.store).len(), #[cfg(sexjs_native)] Vm::Native(v) => v.memory_bytes() } }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The engine could not be loaded or started.
    Engine(String),
    /// The script threw; the message went to the page's log.
    Thrown,
    /// The engine itself trapped (out of memory, stack): it is unusable now.
    Trapped(String),
}

fn args_of(data: &[u8], ptr: i32, len: i32) -> Option<Vec<&[u8]>> {
    let start = ptr as u32 as usize;
    let end = start.checked_add(len as u32 as usize)?;
    let mut bytes = data.get(start..end)?;
    let mut out = Vec::new();
    while bytes.len() >= 4 {
        let n = u32::from_le_bytes(bytes[..4].try_into().ok()?) as usize;
        out.push(bytes.get(4..4 + n)?);
        bytes = &bytes[4 + n..];
    }
    Some(out)
}

impl<P: Page + 'static> Script<P> {
    /// Loads the engine and runs the prelude.
    /// Loads the engine (machine code where this build has it) and runs the prelude.
    pub fn new(page: P, limits: Limits) -> Result<Self, Error> {
        #[cfg(sexjs_native)]
        {
            let mut vm = native::Native::new(page, limits.memory_bytes)?;
            if vm.init(limits.heap_bytes as i32)? != 0 { return Err(Error::Engine(String::from("init"))); }
            return Self::start_realm(Vm::Native(vm), limits, prelude());
        }
        #[allow(unreachable_code)]
        Self::with_engine(QUICKJS_WASM, page, limits)
    }

    /// Whether this build runs scripts as machine code rather than on the interpreter.
    pub const NATIVE: bool = cfg!(sexjs_native);

    fn start_realm(vm: Vm<P>, limits: Limits, bootstrap: &str) -> Result<Self, Error> {
        let mut script = Self { vm, worlds: 1, budget_ms: 0, load_budget_ms: 0, #[cfg(feature = "baseline-jit")] execution_ns: 0 };
        // The prelude is ours: no time budget, which a slow machine could exceed.
        #[cfg(feature = "baseline-jit")]
        script.set_jit_enabled(false);
        script.eval(include_str!("webassembly.js"), "webassembly.js")?;
        script.eval(include_str!("worker_codec.js"), "worker-codec.js")?;
        script.eval(bootstrap, "prelude.js")?;
        #[cfg(feature = "baseline-jit")]
        script.set_jit_enabled(true);
        script.budget_ms = limits.budget_ms as i32;
        script.load_budget_ms = limits.load_budget_ms as i32;
        Ok(script)
    }

    /// Loads `wasm` (a quickjs.wasm build) on the wasmi interpreter.

    pub fn with_engine(wasm: &[u8], page: P, limits: Limits) -> Result<Self, Error> {
        Self::interpreted_realm(wasm, page, limits, prelude(), None)
    }

    fn interpreted_realm(wasm: &[u8], page: P, limits: Limits, bootstrap: &str, fuel: Option<u64>) -> Result<Self, Error> {
        let e = |m: &str| Error::Engine(String::from(m));
        let mut config = Config::default();
        // Translate each function when it first runs: a page uses a small part of the engine.
        config.compilation_mode(wasmi::CompilationMode::Lazy).consume_fuel(fuel.is_some());
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm).map_err(|x| Error::Engine(format!("{x}")))?;
        let store_limits = StoreLimitsBuilder::new().memory_size(limits.memory_bytes).memories(1).tables(4).table_elements(100_000).instances(1).build();
        let mut store = Store::new(&engine, State { #[cfg(feature = "jit-profile")] profile: ExecutionProfile::default(), page, result: Vec::new(), limits: store_limits, #[cfg(feature = "baseline-jit")] jit: baseline::Jit::default() });
        store.limiter(|s| &mut s.limits);
        if let Some(n) = fuel { store.set_fuel(n).map_err(trapped)?; }
        let mut linker = Linker::<State<P>>::new(&engine);
        link(&mut linker).map_err(|_| e("link"))?;
        let instance = linker.instantiate_and_start(&mut store, &module).map_err(|x| Error::Engine(format!("{x}")))?;
        let memory = instance.get_memory(&store, "memory").ok_or_else(|| e("no memory"))?;
        if let Ok(init) = instance.get_typed_func::<(), ()>(&store, "_initialize") { init.call(&mut store, ()).map_err(|x| Error::Engine(format!("{x}")))?; }
        let start = instance.get_typed_func::<i32, i32>(&store, "sx_init").map_err(|_| e("sx_init"))?;
        let mut w = Wasmi {
            alloc: instance.get_typed_func(&store, "sx_alloc").map_err(|_| e("sx_alloc"))?,
            free: instance.get_typed_func(&store, "sx_free").map_err(|_| e("sx_free"))?,
            eval: instance.get_typed_func(&store, "sx_eval").map_err(|_| e("sx_eval"))?,
            module: instance.get_typed_func(&store, "sx_module").map_err(|_| e("sx_module"))?,
            ready: instance.get_typed_func(&store, "sx_modules_ready").map_err(|_| e("sx_modules_ready"))?,
            dispatch: instance.get_typed_func(&store, "sx_dispatch").map_err(|_| e("sx_dispatch"))?,
            world: instance.get_typed_func(&store, "sx_world").map_err(|_| e("sx_world"))?,
            #[cfg(feature = "baseline-jit")]
            own_cache_stats: instance.get_typed_func(&store, "sx_own_cache_stats").ok(),
            store, memory,
        };
        if start.call(&mut w.store, limits.heap_bytes as i32).map_err(|x| Error::Engine(format!("{x}")))? != 0 { return Err(e("init")); }
        Self::start_realm(Vm::Wasmi(w), limits, bootstrap)
    }

    pub fn page(&self) -> &P { self.vm.page() }
    pub fn page_mut(&mut self) -> &mut P { self.vm.page_mut() }

    /// Elapsed guest execution time (including host calls), excluding network
    /// waits outside the VM. This is not host CPU time or total page-load time.
    #[cfg(feature = "baseline-jit")]
    pub fn execution_ns(&self) -> u64 { self.execution_ns }

    fn timed<T>(&mut self, f: impl FnOnce(&mut Vm<P>) -> Result<T, Error>) -> Result<T, Error> {
        #[cfg(feature = "baseline-jit")]
        let before = self.vm.page_mut().now_ns();
        let result = f(&mut self.vm);
        #[cfg(feature = "baseline-jit")]
        { self.execution_ns = self.execution_ns.saturating_add(self.vm.page_mut().now_ns().saturating_sub(before)); }
        result
    }

    fn put(&mut self, bytes: &[u8]) -> Result<i32, Error> {
        let p = self.vm.alloc(bytes.len().max(1) as i32)?;
        if p == 0 { return Err(Error::Trapped(String::from("out of memory"))); }
        self.vm.write(p as u32 as usize, bytes)?;
        Ok(p)
    }

    /// Runs a classic script. `name` shows in error stacks.
    pub fn eval(&mut self, source: &str, name: &str) -> Result<(), Error> {
        self.eval_reporting(source, name, 0)
    }

    /// Evaluates a browser-owned classic resource without exposing source bytes
    /// to page hooks. The real exception reaches page callbacks only when readable;
    /// opaque cross-origin errors expose null and the standard generic message.
    pub fn eval_resource(&mut self, source: &str, name: &str, muted_errors: bool) -> Result<(), Error> {
        self.eval_reporting(source, name, if muted_errors { 2 } else { 1 })
    }

    fn eval_reporting(&mut self, source: &str, name: &str, mode: i32) -> Result<(), Error> {
        let src = self.put(source.as_bytes())?;
        let nm = self.put(name.as_bytes())?;
        let budget = self.load_budget_ms;
        let r = self.timed(|vm| vm.eval((src, source.len() as i32, nm, name.len() as i32, budget, mode)));
        self.vm.free(src);
        self.vm.free(nm);
        let r = match r { Ok(0) => Ok(()), Ok(_) => Err(Error::Thrown), Err(x) => Err(x) };
        // Drawing the script queued reaches the page even if it threw afterwards.
        if !matches!(r, Err(Error::Trapped(_))) { self.dispatch("flush")?; }
        r
    }

    /// Runs a module script whose address is `name` (the base for its imports). Every
    /// module it imports must be loaded first: see [`Script::module_needs`].
    pub fn eval_module(&mut self, source: &str, name: &str) -> Result<(), Error> {
        let r = self.module_call(source, name, false);
        if !matches!(r, Err(Error::Trapped(_))) { self.dispatch("flush")?; }
        r
    }

    /// The addresses of modules that the module script `source` (at `name`) imports,
    /// directly or through others, that the page has not been given yet
    /// ([`Page::module_source`]). Runs none of it. Load these, then ask again, until
    /// nothing is missing.
    /// (Modules a held `import()` wants, not yet taken, come along too.)
    pub fn module_needs(&mut self, source: &str, name: &str) -> Result<Vec<String>, Error> {
        let r = self.module_call(source, name, true);
        let wanted = self.vm.page_mut().take_wanted_modules();
        match r { Err(Error::Trapped(x)) => Err(Error::Trapped(x)), _ => Ok(wanted) }
    }

    /// The modules that `import()` calls are waiting for (the page noted them while a
    /// script ran). Give the page each one's source, then call [`Script::modules_ready`].
    pub fn modules_wanted(&mut self) -> Vec<String> { self.vm.page_mut().take_wanted_modules() }

    /// Runs the waiting `import()` calls whose module graphs are now all given (asking
    /// for more where they import further modules). Returns how many still wait.
    pub fn modules_ready(&mut self) -> Result<usize, Error> {
        let budget = self.budget_ms;
        let r = self.timed(|vm| vm.ready(budget))?;
        self.dispatch("flush")?;
        Ok(r.max(0) as usize)
    }

    fn module_call(&mut self, source: &str, name: &str, discover: bool) -> Result<(), Error> {
        let src = self.put(source.as_bytes())?;
        let nm = self.put(name.as_bytes())?;
        let budget = self.load_budget_ms;
        let r = self.timed(|vm| vm.module((src, source.len() as i32, nm, name.len() as i32, budget, discover as i32)));
        self.vm.free(src);
        self.vm.free(nm);
        match r { Ok(0) => Ok(()), Ok(_) => Err(Error::Thrown), Err(x) => Err(x) }
    }

    /// Runs `f` in isolated world `world` (1..16: one per extension's content scripts;
    /// 0 is the page's own), a script context of its own over the same document, as in
    /// Chrome. The first time, the world is made and gets the prelude: `prepare` sees
    /// the page just before that (to hand the new world what only it may take), and
    /// `made` is true. The page's own world is selected again afterwards.
    pub fn in_world<T>(&mut self, world: u8, prepare: impl FnOnce(&mut P), f: impl FnOnce(&mut Self, bool) -> T) -> Result<T, Error> {
        let made = match self.vm.world(world as i32)? {
            1 => {
                self.worlds |= 1 << (world & 15);
                prepare(self.vm.page_mut());
                let r = self.eval(include_str!("webassembly.js"), "webassembly.js").and_then(|_| self.eval(include_str!("worker_codec.js"), "worker-codec.js")).and_then(|_| self.eval(prelude(), "prelude.js"));
                if let Err(e) = r { let _ = self.vm.world(0); return Err(e); }
                true
            }
            0 => false,
            _ => return Err(Error::Engine(String::from("world"))),
        };
        let out = f(self, made);
        self.vm.world(0)?;
        Ok(out)
    }

    /// Whether isolated world `world` has been made (see [`Script::in_world`]).
    pub fn has_world(&self, world: u8) -> bool { world < 16 && self.worlds & (1 << world) != 0 }

    /// Calls the prelude's `__sx_dispatch` with `message`: `tick`, `click\tNODE`,
    /// `key\tTYPE\tKEY`, `load`. Returns its result (-1 if it threw).
    pub fn dispatch(&mut self, message: &str) -> Result<i32, Error> {
        let m = self.put(message.as_bytes())?;
        // Resource completion can resume page initialization in a promise job,
        // including scene construction after the last texture image decodes.
        let resource_load = message.starts_with("fetched\t") || message.starts_with("pictures\n");
        let budget = if resource_load { self.load_budget_ms.max(self.budget_ms) } else { self.budget_ms };
        // A first WebGL frame can compile many material variants. Keep its total
        // callback budget within the caller's load limit and 80 seconds.
        let graphics_budget = self.load_budget_ms.min(80_000);
        let r = self.timed(|vm| vm.dispatch((m, message.len() as i32, budget, graphics_budget)));
        self.vm.free(m);
        r
    }

    /// Enables/disables the experimental tier without changing the interpreter.
    #[cfg(feature = "baseline-jit")]
    pub fn set_jit_enabled(&mut self, enabled: bool) {
        match &mut self.vm {
            Vm::Wasmi(w) => w.store.data_mut().jit.enabled = enabled,
            #[cfg(sexjs_native)] Vm::Native(v) => v.set_jit_enabled(enabled),
        }
    }
    #[cfg(feature = "baseline-jit")]
    pub fn jit_stats(&self) -> baseline::Stats {
        match &self.vm {
            Vm::Wasmi(w) => w.store.data().jit.stats,
            #[cfg(sexjs_native)] Vm::Native(v) => v.jit_stats(),
        }
    }

    #[cfg(feature = "jit-profile")]
    pub fn execution_profile(&self) -> ExecutionProfile {
        match &self.vm {
            Vm::Wasmi(w) => w.store.data().profile,
            #[cfg(sexjs_native)] Vm::Native(v) => v.execution_profile(),
        }
    }

    /// Guest own-property cache hits and misses; separate from native JIT code.
    #[cfg(feature = "baseline-jit")]
    pub fn own_property_cache_stats(&mut self) -> Result<[u64; 2], Error> {
        self.guest_fast_path_stats().map(|s| [s[0], s[1]])
    }
    /// Own-property hits/misses, string concatenations and string comparisons.
    /// All four counters describe guest fast paths, not native-compiled functions.
    #[cfg(feature = "baseline-jit")]
    pub fn guest_fast_path_stats(&mut self) -> Result<[u64; 4], Error> {
        match &mut self.vm {
            Vm::Wasmi(w) => {
                let Some(f) = w.own_cache_stats else { return Ok([0; 4]); };
                let at = f.call(&mut w.store, ()).map_err(trapped)? as usize;
                let mut bytes = [0; 32];
                w.memory.read(&w.store, at, &mut bytes).map_err(|_| Error::Trapped(String::from("cache stats")))?;
                Ok(core::array::from_fn(|i| u64::from_le_bytes(bytes[i*8..i*8+8].try_into().unwrap())))
            },
            #[cfg(sexjs_native)] Vm::Native(v) => v.guest_fast_path_stats(),
        }
    }

    /// Bytes of linear memory the engine holds.
    pub fn memory_bytes(&self) -> usize { self.vm.memory_bytes() }
}

fn sync_guest_memory(page: &mut dyn Page, memory: &mut [u8], world: u32, id: u32, ptr: u32, len: u32, write: u32) -> bool {
    if world >= 16 || write > 1 { return false; }
    let Some(end) = (ptr as usize).checked_add(len as usize) else { return false };
    let Some(view) = memory.get_mut(ptr as usize..end) else { return false };
    page.sync_wasm_memory(world as u8, id, view, write == 1)
}

fn link<P: Page + 'static>(linker: &mut Linker<State<P>>) -> Result<(), wasmi::errors::LinkerError> {
    type C<'a, P> = Caller<'a, State<P>>;
    fn mem<P>(c: &C<'_, P>) -> Option<Memory> { match c.get_export("memory") { Some(Extern::Memory(m)) => Some(m), _ => None } }
    linker.func_wrap("dom", "call", |mut c: C<'_, P>, op: i32, ptr: i32, len: i32| -> i32 {
        let Some(m) = mem(&c) else { return -1 };
        let (data, state) = m.data_and_store_mut(&mut c);
        let Some(args) = args_of(data, ptr, len) else { return -1 };
        #[cfg(feature = "jit-profile")]
        let before = state.page.profile_ns();
        let r = if let Some(r) = engine_op(op as u32, &args) { r } else if op as u32 >= BYTE_OPS { state.page.call_bytes(op as u32, &args) } else {
            let Some(text) = args.iter().map(|a| core::str::from_utf8(a).ok()).collect::<Option<Vec<&str>>>() else { return -1 };
            state.page.call(op as u32, &text).map(String::into_bytes)
        };
        #[cfg(feature = "jit-profile")]
        state.profile.host(op as u32, state.page.profile_ns().saturating_sub(before));
        match r {
            Some(r) => { let n = r.len() as i32; state.result = r; n }
            None => -1,
        }
    })?;
    linker.func_wrap("dom", "memsync", |mut c: C<'_, P>, world: u32, id: u32, ptr: u32, len: u32, write: u32| -> i32 {
        let Some(memory) = mem(&c) else { return 0 };
        let (data, state) = memory.data_and_store_mut(&mut c);
        sync_guest_memory(&mut state.page, data, world, id, ptr, len, write) as i32
    })?;
    linker.func_wrap("dom", "result", |mut c: C<'_, P>, out: i32| {
        let Some(m) = mem(&c) else { return };
        let (data, state) = m.data_and_store_mut(&mut c);
        let r = core::mem::take(&mut state.result);
        let at = out as u32 as usize;
        if let Some(dst) = data.get_mut(at..at + r.len()) { dst.copy_from_slice(&r); }
    })?;
    // Protocol 3 supplies scalar argument/closure snapshots. Older guests
    // keep interpreter fallback rather than passing a different input shape.
    linker.func_wrap("dom", "jit_available", |c: C<'_, P>| -> i32 {
        #[cfg(feature = "baseline-jit")] { if c.data().jit.enabled {3} else {0} }
        #[cfg(not(feature = "baseline-jit"))] { let _ = c; 0 }
    })?;
    linker.func_wrap("dom", "jit", |_: C<'_, P>, _: i32, _: i32, _: i32, _: i32, _: i32| -> i32 { 0 })?;
    linker.func_wrap("dom", "jit_v2", |_: C<'_, P>, _: i32, _: i32, _: i32, _: i32, _: i32| -> i32 { 0 })?;
    linker.func_wrap("dom", "jit_v3", |mut c: C<'_, P>, pc: i32, len: i32, argv: i32, argc: i32, out: i32| -> i32 {
        #[cfg(feature = "baseline-jit")]
        {
            let Some(m) = mem(&c) else { return 0 };
            let (data, state) = m.data_and_store_mut(&mut c);
            #[cfg(feature = "jit-profile")]
            let before = state.page.profile_ns();
            let result = state.jit.run_v3(data, pc as u32, len as u32, argv as u32, argc as u32, out as u32) as i32;
            #[cfg(feature = "jit-profile")]
            state.profile.jit(state.page.profile_ns().saturating_sub(before));
            return result;
        }
        #[cfg(not(feature = "baseline-jit"))]
        { let _ = (&mut c, pc, len, argv, argc, out); 0 }
    })?;
    const W: &str = "wasi_snapshot_preview1";
    linker.func_wrap(W, "clock_time_get", |mut c: C<'_, P>, id: i32, _p: i64, at: i32| -> i32 {
        let now = if id == 0 { c.data_mut().page.realtime_ns() } else { c.data_mut().page.now_ns() };
        let Some(m) = mem(&c) else { return 21 };
        if m.write(&mut c, at as u32 as usize, &now.to_le_bytes()).is_err() { return 21; }
        0
    })?;
    linker.func_wrap(W, "random_get", |mut c: C<'_, P>, ptr: i32, len: i32| -> i32 {
        let mut s = c.data_mut().page.now_ns() ^ 0x9E37_79B9_7F4A_7C15;
        let Some(m) = mem(&c) else { return 21 };
        let data = m.data_mut(&mut c);
        let at = ptr as u32 as usize;
        let Some(out) = data.get_mut(at..at + len as u32 as usize) else { return 21 };
        for b in out { s ^= s << 13; s ^= s >> 7; s ^= s << 17; *b = s as u8; }
        0
    })?;
    // Console output goes through op::LOG; libc's own stdio has nowhere to write.
    linker.func_wrap(W, "fd_write", |mut c: C<'_, P>, _fd: i32, iovs: i32, count: i32, written: i32| -> i32 {
        let Some(m) = mem(&c) else { return 21 };
        let data = m.data_mut(&mut c);
        let mut total = 0u32;
        for i in 0..count.max(0) as usize {
            let at = iovs as u32 as usize + i * 8;
            let Some(b) = data.get(at + 4..at + 8) else { return 21 };
            total += u32::from_le_bytes(b.try_into().unwrap());
        }
        let at = written as u32 as usize;
        if let Some(o) = data.get_mut(at..at + 4) { o.copy_from_slice(&total.to_le_bytes()); }
        0
    })?;
    linker.func_wrap(W, "fd_close", |_: C<'_, P>, _fd: i32| -> i32 { 8 })?;
    linker.func_wrap(W, "fd_fdstat_get", |_: C<'_, P>, _fd: i32, _at: i32| -> i32 { 8 })?;
    linker.func_wrap(W, "fd_seek", |_: C<'_, P>, _fd: i32, _o: i64, _w: i32, _at: i32| -> i32 { 8 })?;
    Ok(())
}
