// SPDX-License-Identifier: GPL-3.0-only
//! Cooperative dedicated workers. Each gets its own fuel-metered QuickJS
//! interpreter, message queues, and Wasm module store. Its Page has no DOM.
use crate::{op, wasm, Limits, Page, Script, Vm, QUICKJS_WASM};
use alloc::{
    boxed::Box,
    collections::VecDeque,
    format,
    string::{String, ToString},
    vec::Vec,
};

// A scene may keep one four-worker Draco loader alive while another loads
// secondary models. Workers still share the page-level count ceiling.
const WORKERS: usize = 8;
const SOURCE_BYTES: usize = 1 << 20;
const QUEUE_BYTES: usize = 8 << 20;
const MESSAGE_BYTES: usize = 4 << 20;
const MESSAGES: usize = 32;
const TASK_FUEL: u64 = 2_000_000_000;
const LOAD_FUEL: u64 = 800_000_000;
// A message may span several page tasks, including Promise jobs dispatched by
// QuickJS after onmessage returns. Its total allowance is never replenished
// by posting another message to the same worker.
const SLICE_FUEL: u64 = 100_000_000;
// Running QuickJS through a metered interpreter charges a block for every
// iteration of Emscripten's typed-array copy loop. Give larger binary messages
// proportionally more turns, while keeping each turn and the total bounded.
const MIN_MESSAGE_SLICES: usize = 160;
const MAX_MESSAGE_SLICES: usize = 4096;
fn message_slices(bytes: usize) -> u16 {
    (MIN_MESSAGE_SLICES + bytes / 32).min(MAX_MESSAGE_SLICES) as u16
}
const BOOT_FUEL: u64 = 1_000_000_000;

#[derive(Default)]
struct Queue {
    bytes: usize,
    messages: VecDeque<Vec<u8>>,
}
impl Queue {
    fn push(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        if self.messages.len() >= MESSAGES
            || bytes.len() > MESSAGE_BYTES
            || bytes.len() > QUEUE_BYTES - self.bytes
        {
            return None;
        }
        self.messages.push_back(bytes.to_vec());
        self.bytes += bytes.len();
        Some(b"1".to_vec())
    }
    fn pop(&mut self) -> Option<Vec<u8>> {
        let v = self.messages.pop_front()?;
        self.bytes -= v.len();
        Some(v)
    }
}

struct WorkerPage {
    clock: fn() -> u64,
    epoch: u64,
    url: String,
    name: String,
    incoming: Option<Vec<u8>>,
    outgoing: Queue,
    closed: bool,
    error: String,
    wasm: wasm::Hub,
}
impl Page for WorkerPage {
    fn sync_wasm_memory(&mut self, world: u8, id: u32, bytes: &mut [u8], write: bool) -> bool {
        self.wasm.sync_memory(world, id, bytes, write)
    }
    fn now_ns(&mut self) -> u64 {
        (self.clock)()
    }
    fn realtime_ns(&mut self) -> u64 {
        self.epoch.saturating_add((self.clock)())
    }
    fn call(&mut self, op: u32, args: &[&str]) -> Option<String> {
        if op == op::LOG && args.first() == Some(&"2") {
            self.error = args.get(1)?.chars().take(512).collect();
        }
        None
    }
    fn call_bytes(&mut self, operation: u32, args: &[&[u8]]) -> Option<Vec<u8>> {
        match operation {
            op::WASM => self.wasm.call(0, args),
            op::WORKER => match *args.first()? {
                b"take" => self.incoming.take(),
                b"post" if !self.closed => self.outgoing.push(args.get(1)?),
                b"close" => {
                    self.closed = true;
                    Some(b"1".to_vec())
                }
                b"now" => Some(((self.clock)() / 1_000_000).to_string().into_bytes()),
                b"url" => Some(self.url.as_bytes().to_vec()),
                b"name" => Some(self.name.as_bytes().to_vec()),
                _ => None,
            },
            _ => None,
        }
    }
}
struct Worker {
    id: u32,
    world: u8,
    start: Option<(WorkerPage, String)>,
    vm: Option<Box<Script<WorkerPage>>>,
    inbox: Queue,
    message_arg: i32,
    paused: Option<wasmi::TypedResumableCallOutOfFuel<i32>>,
    remaining: u16,
}
fn meter(vm: &mut Script<WorkerPage>, fuel: u64) -> Result<(), String> {
    match &mut vm.vm {
        Vm::Wasmi(w) => w
            .store
            .set_fuel(fuel)
            .map_err(|_| "Worker fuel unavailable".into()),
        #[cfg(sexjs_native)]
        Vm::Native(_) => Err("Expected a metered worker interpreter".into()),
    }
}

impl Worker {
    fn message_slice(&mut self) -> Result<bool, String> {
        use wasmi::TypedResumableCall;
        let vm = self.vm.as_mut().ok_or("Worker stopped")?;
        if self.paused.is_none() {
            let Some(packet) = self.inbox.pop() else {
                return Ok(true);
            };
            self.remaining = message_slices(packet.len());
            vm.page_mut().incoming = Some(packet);
        }
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or("Worker message exceeded its total fuel limit")?;
        meter(vm, SLICE_FUEL)?;
        let w = match &mut vm.vm {
            Vm::Wasmi(w) => w,
            #[cfg(sexjs_native)]
            Vm::Native(_) => return Err("Expected a metered worker interpreter".into()),
        };
        // A wall deadline would expire while the worker is suspended. Fuel
        // bounds actual execution and the parent may terminate between slices.
        let result = match self.paused.take() {
            Some(stack) => stack.resume(&mut w.store),
            None => w
                .dispatch
                .call_resumable(&mut w.store, (self.message_arg, 7, 0, 0)),
        }
        .map_err(|e| format!("Worker message failed: {e}"))?;
        match result {
            TypedResumableCall::Finished(n) if n >= 0 => Ok(true),
            TypedResumableCall::Finished(_) => {
                Err(format!("Worker message failed: {}", vm.page().error))
            }
            TypedResumableCall::HostTrap(t) => {
                Err(format!("Worker message failed: {}", t.host_error()))
            }
            TypedResumableCall::OutOfFuel(stack) => {
                if self.remaining == 0 { return Err("Worker message exceeded its total fuel limit".into()); }
                if stack.required_fuel() > SLICE_FUEL {
                    return Err(format!("Worker instruction requires {} fuel", stack.required_fuel()));
                }
                self.paused = Some(stack);
                Ok(false)
            }
        }
    }

    fn step(&mut self) -> Result<Vec<u8>, String> {
        if let Some((page, source)) = self.start.take() {
            let url = page.url.clone();
            let limits = Limits {
                memory_bytes: 40 << 20,
                heap_bytes: 28 << 20,
                budget_ms: 1000,
                load_budget_ms: 2000,
            };
            let mut vm = Script::interpreted_realm(
                QUICKJS_WASM,
                page,
                limits,
                include_str!("worker.js"),
                Some(BOOT_FUEL),
            )
            .map_err(|e| format!("Worker initialization failed: {e:?}"))?;
            meter(&mut vm, LOAD_FUEL)?;
            vm.eval(&source, &url)
                .map_err(|e| format!("Worker script failed: {e:?} {}", vm.page().error))?;
            self.message_arg = vm
                .put(b"message")
                .map_err(|e| format!("Worker setup failed: {e:?}"))?;
            self.vm = Some(Box::new(vm));
        }
        let vm = self.vm.as_mut().ok_or("Worker stopped")?;
        if !vm.page().outgoing.messages.is_empty() {
            return Ok(b"message".to_vec());
        }
        if vm.page().closed {
            return Ok(b"closed".to_vec());
        }
        if !self.message_slice()? {
            return Ok(b"0".to_vec());
        }
        let vm = self.vm.as_mut().ok_or("Worker stopped")?;
        meter(vm, TASK_FUEL)?;
        let next = vm
            .dispatch("tick")
            .map_err(|e| format!("Worker interrupted: {e:?}"))?;
        Ok(if !vm.page().outgoing.messages.is_empty() {
            b"message".to_vec()
        } else if vm.page().closed {
            b"closed".to_vec()
        } else if !self.inbox.messages.is_empty() {
            b"0".to_vec()
        } else {
            next.to_string().into_bytes()
        })
    }
}

#[derive(Default)]
pub(crate) struct Workers {
    next: u32,
    list: Vec<Worker>,
}
impl Workers {
    pub(crate) fn call(
        &mut self,
        world: u8,
        args: &[&[u8]],
        clock: fn() -> u64,
        epoch: u64,
    ) -> Option<Vec<u8>> {
        let verb = *args.first()?;
        if verb == b"new" {
            let source = *args.get(1)?;
            let url = *args.get(2)?;
            let name = *args.get(3)?;
            if self.list.len() >= WORKERS
                || source.len() > SOURCE_BYTES
                || url.len() > 2048
                || name.len() > 256
            {
                return None;
            }
            let source = core::str::from_utf8(source).ok()?.into();
            let id = self.next.checked_add(1)?;
            let page = WorkerPage {
                clock,
                epoch,
                url: core::str::from_utf8(url).ok()?.into(),
                name: core::str::from_utf8(name).ok()?.into(),
                outgoing: Default::default(),
                incoming: None,
                closed: false,
                error: String::new(),
                wasm: wasm::Hub::for_worker(),
            };
            self.next = id;
            self.list.push(Worker {
                id,
                world,
                start: Some((page, source)),
                vm: None,
                inbox: Default::default(),
                message_arg: 0,
                paused: None,
                remaining: 0,
            });
            return Some(id.to_string().into_bytes());
        }
        let id = core::str::from_utf8(args.get(1)?)
            .ok()?
            .parse::<u32>()
            .ok()?;
        let ix = self
            .list
            .iter()
            .position(|w| w.id == id && w.world == world)?;
        match verb {
            b"post" => self.list[ix].inbox.push(args.get(2)?),
            b"take" => self.list[ix].vm.as_mut()?.page_mut().outgoing.pop(),
            b"terminate" => {
                self.list.swap_remove(ix);
                Some(b"1".to_vec())
            }
            b"pump" => match self.list[ix].step() {
                Ok(v) => {
                    if v == b"closed" {
                        self.list.swap_remove(ix);
                    }
                    Some(v)
                }
                Err(e) => {
                    self.list.swap_remove(ix);
                    Some(format!("error\t{e}").into_bytes())
                }
            },
            _ => None,
        }
    }
}
