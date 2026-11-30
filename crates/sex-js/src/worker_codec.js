// SPDX-License-Identifier: GPL-3.0-only
(function() {
  const pack = globalThis.__sx_worker_pack, unpack = globalThis.__sx_worker_unpack;
  const detach = globalThis.__sx_worker_detach;
  delete globalThis.__sx_worker_pack; delete globalThis.__sx_worker_unpack; delete globalThis.__sx_worker_detach;
  function cloneError(reason) { const e = new Error(String(reason)); e.name = 'DataCloneError'; return e; }
  function post(send, data, transfer) {
    const list = transfer == null ? [] : Array.from(transfer.transfer ?? transfer);
    if (list.length > 128) throw cloneError('Too many transferred buffers');
    const unique = new Set();
    for (const b of list) {
      if (!(b instanceof ArrayBuffer) || unique.has(b)) throw cloneError('Invalid transfer list');
      try { new Uint8Array(b); } catch (e) { throw cloneError(e); }
      unique.add(b);
    }
    let bytes;
    try { bytes = pack(data); } catch (err) { throw cloneError(err); }
    if (send(bytes) !== '1') throw new RangeError('Worker message queue is full');
    for (const b of list) detach(b);
  }
  globalThis.__sx_worker_codec = {post, unpack};
})();
