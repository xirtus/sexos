// SPDX-License-Identifier: GPL-3.0-only
//! Document-owned interpreted WebAssembly. JS imports suspend the interpreter
//! and resume through the same byte bridge without re-entering QuickJS from Rust.
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use serde_json::{json, Value};
use wasmi::{
    Config, Engine, Error, ExternType, Func, FuncType, Instance, Linker, Module, ResumableCall,
    ResumableCallHostTrap, Store, StoreLimits, StoreLimitsBuilder, Val, ValType,
};

const MODULES: usize = 8;
const INSTANCES: usize = 4;
const MODULE_BYTES: usize = 1 << 20;
const MEMORY_BYTES: usize = 16 << 20;
const CHUNK: usize = 1 << 20;
const FUEL: u64 = 2_000_000;
const WORKER_FUEL: u64 = 250_000_000;
const MAX_NESTING: usize = 8;

#[derive(Default)]
pub(crate) struct Hub {
    worker: bool,
    modules: Vec<(u8, Module)>,
    instances: Vec<(u8, Live)>,
}

struct State {
    limits: StoreLimits,
    callback: Option<Value>,
}

struct Live {
    fuel: u64,
    instance: Instance,
    store: Store<State>,
    suspended: Vec<(ResumableCallHostTrap, Vec<Val>)>,
    table_functions: Vec<Func>,
}

fn text(bytes: &[u8]) -> Option<&str> {
    core::str::from_utf8(bytes).ok()
}
fn index(bytes: &[u8]) -> Option<usize> {
    text(bytes)?.parse::<usize>().ok()?.checked_sub(1)
}
fn decimal(n: usize) -> Vec<u8> {
    n.to_string().into_bytes()
}

fn type_name(t: ValType) -> &'static str {
    match t {
        ValType::I32 => "i32",
        ValType::I64 => "i64",
        ValType::F32 => "f32",
        ValType::F64 => "f64",
        _ => "unsupported",
    }
}
fn descriptor(name: &str, ty: &ExternType) -> Value {
    match ty {
        ExternType::Func(f) => json!({"name":name,"kind":"function",
            "params": f.params().iter().copied().map(type_name).collect::<Vec<_>>(),
            "results": f.results().iter().copied().map(type_name).collect::<Vec<_>>() }),
        ExternType::Memory(_) => json!({"name":name,"kind":"memory"}),
        ExternType::Table(_) => json!({"name":name,"kind":"table"}),
        ExternType::Global(_) => json!({"name":name,"kind":"global"}),
    }
}
fn supported(ty: &FuncType) -> bool {
    ty.params().len() <= 32
        && ty.results().len() <= 1
        && ty
            .params()
            .iter()
            .chain(ty.results())
            .all(|t| type_name(*t) != "unsupported")
}

fn parse_val(t: ValType, s: &str) -> Option<Val> {
    if s.len() > 128 {
        return None;
    }
    Some(match t {
        ValType::I32 => Val::I32(s.parse().ok()?),
        ValType::I64 => Val::I64(s.parse().ok()?),
        ValType::F32 => Val::F32(s.parse::<f32>().ok()?.into()),
        ValType::F64 => Val::F64(s.parse::<f64>().ok()?.into()),
        _ => return None,
    })
}
fn float_text(n: f64) -> String {
    if n == f64::INFINITY {
        "Infinity".into()
    } else if n == f64::NEG_INFINITY {
        "-Infinity".into()
    } else {
        n.to_string()
    }
}
fn val_text(v: &Val) -> Option<String> {
    Some(match v {
        Val::I32(n) => n.to_string(),
        Val::I64(n) => n.to_string(),
        Val::F32(n) => float_text(f32::from(*n) as f64),
        Val::F64(n) => float_text(f64::from(*n)),
        _ => return None,
    })
}

// Inspect section counts before Wasmi allocates or translates. Graphics bundles
// use thousands of scalar globals, so give that section its own budget.
fn within_limits(bytes: &[u8]) -> bool {
    use wasmparser::{Parser, Payload};
    for payload in Parser::new(0).parse_all(bytes) {
        let Ok(payload) = payload else { return false };
        let ok = match payload {
            Payload::TypeSection(types) => {
                types.count() <= 2048
                    && types.into_iter_err_on_gc_types().all(|ty| {
                        ty.is_ok_and(|ty| ty.params().len() <= 32 && ty.results().len() <= 32)
                    })
            }
            Payload::ImportSection(section) => section.count() <= 256,
            Payload::FunctionSection(section) => section.count() <= 4096,
            Payload::TableSection(section) => section.count() <= 1,
            Payload::MemorySection(section) => section.count() <= 1,
            Payload::GlobalSection(section) => section.count() <= 4096,
            Payload::ExportSection(section) => section.count() <= 512,
            Payload::ElementSection(section) => section.count() <= 1000,
            Payload::DataSection(section) => section.count() <= 1000,
            Payload::CodeSectionEntry(body) => body.get_locals_reader().is_ok_and(|locals| {
                locals
                    .into_iter()
                    .try_fold(0u32, |sum, item| sum.checked_add(item.ok()?.0))
                    .is_some_and(|n| n <= 8192)
            }),
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    true
}

impl Hub {
    pub(crate) fn for_worker() -> Self { Self { worker: true, ..Self::default() } }

    pub(crate) fn sync_memory(&mut self, world: u8, id: u32, view: &mut [u8], write: bool) -> bool {
        let Some(index) = id.checked_sub(1) else { return false };
        let Some((owner, live)) = self.instances.get_mut(index as usize) else { return false };
        if *owner != world { return false; }
        // Module preflight and linker permit at most one linear memory.
        let Some(mem) = live.instance.exports(&live.store).find_map(|e|e.into_extern().into_memory()) else { return false };
        let bytes = mem.data_mut(&mut live.store);
        if bytes.len() != view.len() { return false; }
        if write { bytes.copy_from_slice(view); } else { view.copy_from_slice(bytes); }
        true
    }

    pub(crate) fn call(&mut self, world: u8, args: &[&[u8]]) -> Option<Vec<u8>> {
        let verb = *args.first()?;
        let arg = *args.get(1)?;
        match verb {
            b"compile" | b"validate" => {
                if arg.len() > MODULE_BYTES
                    || !within_limits(arg)
                    || (verb == b"compile" && self.modules.len() >= MODULES)
                {
                    return None;
                }
                let mut cfg = Config::default();
                cfg.consume_fuel(true)
                    .set_max_recursion_depth(128)
                    .set_max_stack_height(256 << 10)
                    .set_max_cached_stacks(0);
                let engine = Engine::new(&cfg);
                if verb == b"validate" {
                    Module::validate(&engine, arg).ok()?;
                    return Some(b"1".to_vec());
                }
                let module = Module::new(&engine, arg).ok()?;
                self.modules.push((world, module));
                Some(decimal(self.modules.len()))
            }
            b"imports" | b"exports" => {
                let (_, m) = self
                    .modules
                    .get(index(arg)?)
                    .filter(|(owner, _)| *owner == world)?;
                let list: Vec<Value> = if verb == b"imports" {
                    m.imports()
                        .map(|i| {
                            let mut desc = descriptor(i.name(), i.ty());
                            desc["module"] = Value::from(i.module());
                            desc
                        })
                        .collect()
                } else {
                    m.exports().map(|e| descriptor(e.name(), e.ty())).collect()
                };
                serde_json::to_vec(&list).ok()
            }
            b"instance" => {
                if self.instances.len() >= INSTANCES {
                    return None;
                }
                let (_, m) = self
                    .modules
                    .get(index(arg)?)
                    .filter(|(owner, _)| *owner == world)?;
                self.instances.push((world, Live::new(m, if self.worker { WORKER_FUEL } else { FUEL })?));
                Some(decimal(self.instances.len()))
            }
            _ => self
                .instances
                .get_mut(index(arg)?)
                .filter(|(owner, _)| *owner == world)?
                .1
                .operation(verb, &args[2..]),
        }
    }
}

impl Live {
    fn new(module: &Module, fuel: u64) -> Option<Self> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MEMORY_BYTES)
            .memories(1)
            .table_elements(16384)
            .tables(1)
            .instances(1)
            .build();
        let mut store = Store::new(
            module.engine(),
            State {
                limits,
                callback: None,
            },
        );
        store.limiter(|s| &mut s.limits);
        store.set_fuel(fuel).ok()?;
        let mut linker = Linker::<State>::new(module.engine());
        for i in module.imports() {
            let ExternType::Func(ty) = i.ty() else {
                return None;
            };
            if !supported(ty) {
                return None;
            }
            let key = [i.module().to_string(), i.name().to_string()];
            linker
                .func_new(
                    i.module(),
                    i.name(),
                    ty.clone(),
                    move |mut caller, vals, _| {
                        let args = vals
                            .iter()
                            .map(val_text)
                            .collect::<Option<Vec<_>>>()
                            .ok_or_else(|| Error::new("unsupported import argument"))?;
                        caller.data_mut().callback = Some(json!({"import":key,"args":args}));
                        Err(Error::new("suspended JavaScript import"))
                    },
                )
                .ok()?;
        }
        let instance = linker.instantiate_and_start(&mut store, module).ok()?;
        Some(Self {
            fuel,
            instance,
            store,
            suspended: Vec::new(),
            table_functions: Vec::new(),
        })
    }

    fn operation(&mut self, verb: &[u8], args: &[&[u8]]) -> Option<Vec<u8>> {
        match verb {
            b"abort" => {
                self.suspended.pop()?;
                Some(b"1".to_vec())
            }
            b"table_len" | b"table_get" | b"table_set" | b"table_grow" => {
                let table = self.instance.get_table(&self.store, text(args.first()?)?)?;
                if verb == b"table_len" { return Some(decimal(table.size(&self.store) as usize)); }
                let at = text(args.get(1)?)?.parse::<u64>().ok()?;
                if verb == b"table_get" {
                    let value = table.get(&self.store, at)?;
                    if value.is_null() { return Some(b"null".to_vec()); }
                    let func = *value.as_func()?.val()?;
                    if self.table_functions.len() >= 16384 { return None; }
                    self.table_functions.push(*func);
                    let mut desc = descriptor("", &ExternType::Func(func.ty(&self.store)));
                    desc["ref"] = json!(self.table_functions.len());
                    return serde_json::to_vec(&desc).ok();
                }
                let reference = match *args.get(2)? {
                    b"" => wasmi::Ref::null(table.ty(&self.store).element()),
                    token => {
                        let f = if let Some(handle) = token.strip_prefix(b"#") {
                            *self.table_functions.get(index(handle)?)?
                        } else {
                            self.instance.get_func(&self.store, text(token.strip_prefix(b"=")?)?)?
                        };
                        wasmi::Ref::Func(f.into())
                    }
                };
                let result = if verb == b"table_grow" {
                    table.grow(&mut self.store, at, reference).ok()?
                } else {
                    table.set(&mut self.store, at, reference).ok()?;
                    0
                };
                Some(decimal(result as usize))
            }
            b"call" | b"call_ref" => {
                if self.suspended.len() >= MAX_NESTING {
                    return None;
                }
                let func = if verb == b"call_ref" {
                    *self.table_functions.get(index(args.first()?)?)?
                } else {
                    self.instance.get_func(&self.store, text(args.first()?)?)?
                };
                let ty = func.ty(&self.store);
                if !supported(&ty) {
                    return None;
                }
                let provided = text(args.get(1)?)?;
                let mut values = provided.split(',').filter(|_| !provided.is_empty());
                let inputs = ty
                    .params()
                    .iter()
                    .map(|t| parse_val(*t, values.next()?))
                    .collect::<Option<Vec<_>>>()?;
                if values.next().is_some() {
                    return None;
                }
                if self.suspended.is_empty() {
                    self.store.set_fuel(self.fuel).ok()?;
                }
                let mut outputs = ty
                    .results()
                    .iter()
                    .copied()
                    .map(Val::default_for_ty)
                    .collect::<Vec<_>>();
                let r = func
                    .call_resumable(&mut self.store, &inputs, &mut outputs)
                    .ok()?;
                self.outcome(r, outputs)
            }
            b"resume" => {
                let (trap, mut outputs) = self.suspended.pop()?;
                let ty = trap.host_func().ty(&self.store);
                let inputs = ty
                    .results()
                    .iter()
                    .map(|t| parse_val(*t, text(args.first()?)?))
                    .collect::<Option<Vec<_>>>()?;
                let r = trap.resume(&mut self.store, &inputs, &mut outputs).ok()?;
                self.outcome(r, outputs)
            }
            b"read" | b"write" | b"size" | b"grow" => {
                let m = self
                    .instance
                    .get_memory(&self.store, text(args.first()?)?)?;
                if verb == b"size" {
                    return Some(decimal(m.data_size(&self.store)));
                }
                let offset = text(args.get(1)?)?.parse::<usize>().ok()?;
                if verb == b"grow" {
                    return Some(
                        m.grow(&mut self.store, offset as u64)
                            .ok()?
                            .to_string()
                            .into_bytes(),
                    );
                }
                let payload = *args.get(2)?;
                if verb == b"write" {
                    if payload.len() > CHUNK {
                        return None;
                    }
                    m.write(&mut self.store, offset, payload).ok()?;
                    Some(b"1".to_vec())
                } else {
                    let length = text(payload)?.parse::<usize>().ok()?;
                    if length > CHUNK {
                        return None;
                    }
                    Some(
                        m.data(&self.store)
                            .get(offset..offset.checked_add(length)?)?
                            .to_vec(),
                    )
                }
            }
            _ => None,
        }
    }

    fn outcome(&mut self, r: ResumableCall, outputs: Vec<Val>) -> Option<Vec<u8>> {
        let reply = match r {
            ResumableCall::Finished => match outputs.first() {
                Some(v) => json!({"value": val_text(v)?}),
                None => json!({}),
            },
            ResumableCall::HostTrap(trap) => {
                let callback = self.store.data_mut().callback.take()?;
                self.suspended.push((trap, outputs));
                callback
            }
            ResumableCall::OutOfFuel(_) => return None,
        };
        serde_json::to_vec(&reply).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Imports bridge.offset(i32)->i32, exports adjust(x)=offset(x)+1,
    // a one-to-two-page memory and spin() with an infinite loop.
    const MODULE: &[u8] = &[
        0, 97, 115, 109, 1, 0, 0, 0, 1, 9, 2, 96, 1, 127, 1, 127, 96, 0, 0, 2, 17, 1, 6, 98, 114,
        105, 100, 103, 101, 6, 111, 102, 102, 115, 101, 116, 0, 0, 3, 3, 2, 0, 1, 5, 4, 1, 1, 1, 2,
        7, 26, 3, 6, 109, 101, 109, 111, 114, 121, 2, 0, 6, 97, 100, 106, 117, 115, 116, 0, 1, 4,
        115, 112, 105, 110, 0, 2, 10, 19, 2, 9, 0, 32, 0, 16, 0, 65, 1, 106, 11, 7, 0, 3, 64, 12,
        0, 11, 11,
    ];
    #[test]
    fn graphics_global_budget() {
        fn leb(out: &mut Vec<u8>, mut n: usize) {
            while n >= 128 {
                out.push((n as u8) | 128);
                n >>= 7;
            }
            out.push(n as u8);
        }
        for (count, allowed) in [(2518, true), (4097, false)] {
            let mut globals = Vec::new();
            leb(&mut globals, count);
            for _ in 0..count {
                globals.extend_from_slice(&[0x7f, 0, 0x41, 0, 0x0b]);
            }
            let mut module = b"\0asm\x01\0\0\0\x06".to_vec();
            leb(&mut module, globals.len());
            module.extend(globals);
            assert_eq!(
                Hub::default().call(0, &[b"compile", &module]).is_some(),
                allowed
            );
        }
    }
    #[test]
    fn imports_memory_and_fuel_are_instance_local() {
        let mut h = Hub::default();
        assert!(h.call(0, &[b"validate", b"invalid"]).is_none());
        assert_eq!(h.call(0, &[b"validate", MODULE]).unwrap(), b"1");
        assert_eq!(h.call(0, &[b"compile", MODULE]).unwrap(), b"1");
        let imports: Value =
            serde_json::from_slice(&h.call(0, &[b"imports", b"1"]).unwrap()).unwrap();
        assert_eq!(
            imports[0],
            json!({"name":"offset","module":"bridge","kind":"function","params":["i32"],"results":["i32"]})
        );
        assert_eq!(h.call(0, &[b"instance", b"1"]).unwrap(), b"1");
        assert!(h.call(1, &[b"instance", b"1"]).is_none());
        assert!(h.call(1, &[b"read", b"1", b"memory", b"0", b"1"]).is_none());

        let callback: Value =
            serde_json::from_slice(&h.call(0, &[b"call", b"1", b"adjust", b"42"]).unwrap())
                .unwrap();
        assert_eq!(
            callback,
            json!({"import":["bridge","offset"],"args":["42"]})
        );
        assert_eq!(
            h.call(0, &[b"resume", b"1", b"100"]).unwrap(),
            br#"{"value":"101"}"#
        );
        assert!(h.call(0, &[b"call", b"1", b"spin", b""]).is_none());
        assert_eq!(h.call(0, &[b"size", b"1", b"memory"]).unwrap(), b"65536");
        assert!(h
            .call(0, &[b"write", b"1", b"memory", b"65535", b"ab"])
            .is_none());
        assert_eq!(h.call(0, &[b"grow", b"1", b"memory", b"1"]).unwrap(), b"1");
        assert!(h.call(0, &[b"grow", b"1", b"memory", b"1"]).is_none());
        assert!(h
            .call(0, &[b"write", b"1", b"memory", b"65535", b"ab"])
            .is_some());
        assert_eq!(
            h.call(0, &[b"read", b"1", b"memory", b"65535", b"2"])
                .unwrap(),
            b"ab"
        );
        assert_eq!(h.call(0, &[b"instance", b"1"]).unwrap(), b"2");
        assert_eq!(
            h.call(0, &[b"read", b"2", b"memory", b"65535", b"1"])
                .unwrap(),
            [0]
        );
    }
}
