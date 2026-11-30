// SPDX-License-Identifier: GPL-3.0-only
// The dedicated worker runtime has only its own message port and Wasm hub.
(function() {
  'use strict';
  const H = globalThis.__host, codec = globalThis.__sx_worker_codec;
  for (const k of Object.getOwnPropertyNames(globalThis)) if (k === '__host' || k.startsWith('__sx_')) delete globalThis[k];
  const listeners = new Map(), timers = new Map();
  let nextId = 0, closed = false;
  const now = Date.now.bind(Date);
  Object.assign(globalThis, {
    self: globalThis, name: H(96,'name'), location: Object.freeze({href: H(96,'url')}),
    performance: Object.freeze({now: () => Number(H(96,'now'))}),
    importScripts(...urls) { if (urls.length) throw new Error('External worker scripts are unavailable'); },
    console: Object.fromEntries(['log','info','debug','warn','error'].map(k => [k, (...args) => H(1,k === 'error' ? '2' : '0', args.map(String).join(' '))])),
    postMessage(data, transfer) { if (!closed) codec.post(b => H(96,'post',b), data, transfer); },
    close() { closed = true; timers.clear(); H(96,'close'); },
    addEventListener(type, fn) {
      if (typeof fn === 'function' || typeof fn?.handleEvent === 'function') {
        if (!listeners.has(type)) listeners.set(type,new Set());
        listeners.get(type).add(fn);
      }
    },
    removeEventListener(type, fn) { listeners.get(type)?.delete(fn); },
    setTimeout(fn, delay = 0, ...args) {
      if (typeof fn !== 'function') throw new TypeError('Expected a function');
      if (timers.size >= 64) throw new RangeError('Worker timer limit reached');
      const id = ++nextId;
      timers.set(id,{due:now()+Math.min(2147483647, Math.max(0, +delay || 0)), fn, args});
      return id;
    },
    clearTimeout(id) { timers.delete(id); },
    TextDecoder: class TextDecoder { decode(input) {
      const b = input == null ? new ArrayBuffer(0) : input instanceof ArrayBuffer ? input : input.buffer.slice(input.byteOffset,input.byteOffset+input.byteLength);
      return H(90,b);
    }},
    TextEncoder: class TextEncoder { encode(text = '') { return new Uint8Array(H(91|65536,String(text))); } },
  });
  Object.defineProperty(globalThis,'__sx_dispatch',{value(kind) {
    if (closed) return -1;
    if (kind === 'message') {
      const event = {type:'message',data:codec.unpack(H(96|65536,'take')),target:self,currentTarget:self};
      if (typeof self.onmessage === 'function') self.onmessage(event);
      for (const fn of [...(listeners.get('message') || [])]) typeof fn === 'function' ? fn.call(self,event) : fn.handleEvent(event);
    } else if (kind === 'tick') {
      for (const [id,t] of timers) if (t.due <= now()) { timers.delete(id); t.fn(...t.args); break; }
    } else if (kind === 'next-timer') {
      if (!timers.size) return -1;
      return Math.min(2147483647, Math.max(0, Math.min(...[...timers.values()].map(t => t.due)) - now()));
    }
    return 0;
  }});
})();
