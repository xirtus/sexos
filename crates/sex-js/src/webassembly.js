// SPDX-License-Identifier: GPL-3.0-only
(function(H) {
  "use strict";
  // Page-owned Wasm runs in a separate wasmi store. QuickJS views keep their
  // buffer identity across calls, including calls out to a JS import.
  const wasmHost = (verb, ...args) => H(94, verb, ...args);
  const wasmModules = new WeakMap();
  const wasmInstances = new WeakMap();
  class WasmCompileError extends Error { get name() { return 'CompileError'; } }
  class WasmLinkError extends Error { get name() { return 'LinkError'; } }
  class WasmRuntimeError extends Error { get name() { return 'RuntimeError'; } }
  function wasmBytes(value) {
    if (value instanceof ArrayBuffer) return value;
    if (ArrayBuffer.isView(value)) return value.buffer.slice(value.byteOffset, value.byteOffset + value.byteLength);
    throw new TypeError('Expected a WebAssembly BufferSource');
  }
  function moduleId(module) {
    if (!wasmModules.has(module)) throw new TypeError('Expected a WebAssembly module');
    return wasmModules.get(module);
  }
  class WasmModule {
    constructor(bytes) {
      const id = wasmHost('compile', wasmBytes(bytes));
      if (id == null) throw new WasmCompileError('Invalid or oversized WebAssembly module');
      wasmModules.set(this, id);
    }
    static imports(module) { return JSON.parse(wasmHost('imports', moduleId(module))).map(({module, name, kind}) => ({module, name, kind})); }
    static exports(module) { return JSON.parse(wasmHost('exports', moduleId(module))).map(({name, kind}) => ({name, kind})); }
  }
  class WasmMemory {
    constructor() { throw new WasmLinkError('Standalone WebAssembly memory is unavailable'); }
  }
  class WasmTable {
    constructor() { throw new WasmLinkError("Standalone WebAssembly table is unavailable"); }
  }
  function wasmValue(type, value) { return type === 'i64' ? BigInt(value) : Number(value); }
  function wasmArgument(type, value) {
    if (type === 'i64') return String(BigInt.asIntN(64, value));
    const n = +value;
    return Object.is(n, -0) && type !== 'i32' ? '-0' : String(type === 'i32' ? n | 0 : n);
  }
  function wasmInstance(module, imports) {
    const mid = moduleId(module);
    const bindings = new Map();
    for (const desc of JSON.parse(wasmHost('imports', mid))) {
      const fn = imports?.[desc.module]?.[desc.name];
      if (desc.kind !== 'function' || typeof fn !== 'function') throw new WasmLinkError('Missing or unsupported import: ' + desc.name);
      bindings.set(JSON.stringify([desc.module, desc.name]), {fn, desc});
    }
    const id = wasmHost('instance', mid);
    if (id == null) throw new WasmLinkError('Could not instantiate module');
    const exports = Object.create(null), views = new Map();
    function readMemory(name) {
      const rawSize = wasmHost('size', id, name);
      if (rawSize == null) throw new WasmRuntimeError('Missing linear memory');
      const size = Number(rawSize);
      let target = views.get(name);
      if (!target || target.byteLength !== size) {
        target = target && typeof target.transfer === 'function' ? target.transfer(size) : new ArrayBuffer(size);
        views.set(name, target);
      }
      const dest = new Uint8Array(target);
      for (let offset = 0; offset < size; offset += 1048576) {
        const length = Math.min(1048576, size - offset);
        const part = H(94 | 0x10000, 'read', id, name, String(offset), String(length));
        if (!(part instanceof ArrayBuffer) || part.byteLength !== length) throw new WasmRuntimeError('Cannot read linear memory');
        dest.set(new Uint8Array(part), offset);
      }
      return target;
    }
    function flush() {
      for (const [name, view] of views) {
        for (let offset = 0; offset < view.byteLength; offset += 1048576) {
          const part = view.byteLength <= 1048576 ? view : view.slice(offset, offset + 1048576);
          if (wasmHost('write', id, name, String(offset), part) == null) throw new WasmRuntimeError('Cannot write linear memory');
        }
      }
    }
    function refresh() { for (const name of views.keys()) readMemory(name); }
    const functions = new WeakMap();
    function wrapFunction(desc) {
      const fn = (...args) => {
          flush();
          let reply = wasmHost(desc.ref ? 'call_ref' : 'call', id, desc.ref ? String(desc.ref) : desc.name, desc.params.map((type, index) => wasmArgument(type, args[index])).join(','));
          while (true) {
            refresh();
            if (reply == null) throw new WasmRuntimeError('WebAssembly execution failed');
            const result = JSON.parse(reply);
            if (!result.import) return result.value === undefined ? undefined : wasmValue(desc.results[0], result.value);
            try {
              const binding = bindings.get(JSON.stringify(result.import));
              const value = binding.fn(...result.args.map((v, i) => wasmValue(binding.desc.params[i], v)));
              flush();
              reply = wasmHost('resume', id, binding.desc.results.length ? wasmArgument(binding.desc.results[0], value) : '0');
            } catch (err) { wasmHost('abort', id); throw err; }
          }
        };
      functions.set(fn, desc.ref ? '#' + desc.ref : '=' + desc.name);
      return fn;
    }
    for (const desc of JSON.parse(wasmHost('exports', mid))) {
      if (desc.kind === 'memory') {
        exports[desc.name] = Object.create(WasmMemory.prototype, {
          buffer: { get() { return views.get(desc.name) || readMemory(desc.name); } },
          grow: { value(pages) {
            const count = Number(pages);
            if (!Number.isInteger(count) || count < 0 || count > 0xffffffff) throw new TypeError('Invalid page count');
            flush();
            const prior = wasmHost('grow', id, desc.name, String(count));
            if (prior == null) throw new RangeError('Cannot grow linear memory');
            readMemory(desc.name);
            return Number(prior);
          } }
        });
      } else if (desc.kind === 'function') {
        exports[desc.name] = wrapFunction(desc);
      } else if (desc.kind === 'table') {
        const tableOp = (op, index, value) => {
          if (!Number.isInteger(index) || index < 0 || index > 0xffffffff) throw new RangeError('Invalid table index');
          const token = value == null ? '' : functions.get(value);
          if (token === undefined) throw new TypeError('Expected a function from this instance');
          const result = wasmHost(op, id, desc.name, String(index), token);
          if (result == null) throw new RangeError('Table operation failed');
          return result;
        };
        exports[desc.name] = Object.create(WasmTable.prototype, {
          length: {get() { return Number(wasmHost('table_len', id, desc.name)); }},
          get: {value(index) { const f = JSON.parse(tableOp('table_get', index)); return f && wrapFunction(f); }},
          set: {value(index, value) { tableOp('table_set', index, value); }},
          grow: {value(count, value) { return Number(tableOp('table_grow', count, value)); }}
        });
      } else throw new WasmLinkError('Unsupported export: ' + desc.kind);
    }
    return Object.freeze(exports);
  }
  class WasmInstance {
    constructor(module, imports) { wasmInstances.set(this, wasmInstance(module, imports)); }
    get exports() { return wasmInstances.get(this); }
  }
  globalThis.WebAssembly = {
    Module: WasmModule, Instance: WasmInstance, Memory: WasmMemory, Table: WasmTable,
    CompileError: WasmCompileError, LinkError: WasmLinkError, RuntimeError: WasmRuntimeError,
    validate(value) { return wasmHost('validate', wasmBytes(value)) === '1'; },
    async compile(bytes) { return new WasmModule(bytes); },
    async instantiate(source, imports) {
      if (wasmModules.has(source)) return new WasmInstance(source, imports);
      const module = new WasmModule(source);
      return { module, instance: new WasmInstance(module, imports) };
    }
  };

})(globalThis.__host);
