// SPDX-License-Identifier: GPL-3.0-only
// The browser API for page scripts, built over one native call: __host(op, ...strings).
// Op numbers are crates/sex-js/src/lib.rs `op`. Nodes are numbers in the host's tree;
// each has at most one wrapper object here, so identity comparisons work.
(function () {
  'use strict';
  const H = globalThis.__host;
  const workerCodec = globalThis.__sx_worker_codec;
  delete globalThis.__sx_worker_codec;
  const intrinsicEval = globalThis.eval;
  const defineOwn = Object.defineProperty;
  const nativeString = String;
  const promiseSetup = globalThis.__sx_promise_setup;
  const promiseFlags = globalThis.__sx_promise_flags;
  const checkpointEmpty = globalThis.__sx_checkpoint_empty;
  delete globalThis.__sx_promise_setup;
  delete globalThis.__sx_promise_flags;
  delete globalThis.__sx_checkpoint_empty;
  // Which world this is: 0 for the page's own, another for an extension's content
  // scripts (an isolated world: its own globals over the same document). Isolated
  // worlds hear the page's events but leave the browser's default actions to world 0.
  const WORLD = globalThis.__sx_world | 0;
  const ISOLATED = WORLD !== 0;
  const worldPost = globalThis.__sx_world_post, worldOthers = globalThis.__sx_world_others, worldWatch = globalThis.__sx_world_watch;
  delete globalThis.__sx_world; delete globalThis.__sx_world_post; delete globalThis.__sx_world_others; delete globalThis.__sx_world_watch;
  const trustedEvents = new WeakSet();
  const markTrusted = WeakSet.prototype.add.bind(trustedEvents);
  const untrust = WeakSet.prototype.delete.bind(trustedEvents);
  const wasTrusted = WeakSet.prototype.has.bind(trustedEvents);
  delete globalThis.__host;
  const OP = { LOG: 1, BY_ID: 2, QUERY: 3, INFO: 4, GET_ATTR: 5, SET_ATTR: 6, REMOVE_ATTR: 7, GET_TEXT: 8, SET_TEXT: 9,
    GET_HTML: 10, SET_HTML: 11, CREATE_ELEMENT: 12, CREATE_TEXT: 13, INSERT: 14, DETACH: 15, PARENT: 16, CHILDREN: 17,
    ATTR_NAMES: 18, VIEWPORT: 19, NAVIGATE: 20, CLICKABLE: 21, RECT: 22, LOCATION: 23, CANVAS: 24, MEASURE: 25, HIT: 26, VALUE: 27, CARET: 28, MEDIA: 48, GL: 64, GL_QUERY: 65, FETCH: 66, FETCH_BODY: 67, FETCH_ABORT: 97, FETCH_HEAD: 68, COOKIE: 69, MEDIA_APPEND: 70, MSE_TRACE: 92, CANVAS_PIXELS: 93, CLASSIC_SCRIPT: 71, FRAME: 31, POST_MESSAGE: 32, STORAGE: 33, IDB: 34, CAPTURE: 40, RECORDER: 80, PICTURE: 81, RTC: 42, AUDIO: 41, AUDIO_DATA: 77, ADOPTED_STYLES: 35, MATCHES: 36, SVG_CONTEXT: 37, POSITION: 38, HISTORY: 43, WS: 73, WS_TAKE: 74, UTF8_DECODE: 90, UTF8_ENCODE: 91, BASE64_DECODE: 95, GL_FRAME_START: 98, GL_FRAME_END: 99, BITMAP_DECODE: 100, DECOMPRESS: 101 };
  const nodes = new Map();
  const defaultChecked = new WeakMap();

  function fmt(v) {
    if (typeof v === 'string') return v;
    if (v instanceof Error) return v.name + ': ' + v.message;
    if (v instanceof Node) return '<' + v.nodeName.toLowerCase() + '>';
    try { const s = JSON.stringify(v); return s === undefined ? String(v) : s; } catch (e) { return String(v); }
  }
  // Errors logged as errors carry their stack, as in other browsers' consoles: a
  // custom element's connectedCallback failing inside a big site is otherwise untraceable.
  function fmtError(v) { return v instanceof Error && v.stack ? v.name + ': ' + v.message + '\n' + v.stack : fmt(v); }
  function log(level, args) { H(OP.LOG, level, Array.prototype.map.call(args, level === 2 ? fmtError : fmt).join(' ')); }
  const DOM_CODES = { IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5, NotFoundError: 8,
    NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15,
    TypeMismatchError: 17, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21, QuotaExceededError: 22,
    TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25 };
  class DOMException extends Error {
    constructor(message, name) { super(message === undefined ? '' : String(message)); this.name = name === undefined ? 'Error' : String(name); }
    get code() { return DOM_CODES[this.name] || 0; }
  }
  for (const k of Object.keys(DOM_CODES)) DOMException[k.replace(/Error$/, '').replace(/([a-z])([A-Z])/g, '$1_$2').toUpperCase() + '_ERR'] = DOM_CODES[k];
  function domError(msg, name) { return new DOMException(msg, name || 'DOMException'); }
  function check(r) { if (r === '!') throw domError('The operation is not allowed here'); return r; }

  function wrap(id) {
    if (id === null || id === undefined || id === '') return null;
    id = +id;
    let n = nodes.get(id);
    if (n) return n;
    const info = H(OP.INFO, id);
    if (info === null) return null;
    const comma = info.indexOf(',');
    const type = +info.slice(0, comma), name = info.slice(comma + 1);
    if (type === 9) return document;
    const custom = type === 1 && customByName.get(name.toLowerCase());
    if (custom) { upgrading = { id, tag: name }; n = new custom(); upgrading = null; nodes.set(id, n); return n; }
    n = type === 3 ? new Text(null, id) : new (svgElement(id, name) ? (name.toLowerCase() === 'svg' ? SVGSVGElement : SVGElement) : ELEMENT_CLASSES[name] || HTMLElement)(id, name);
    nodes.set(id, n);
    return n;
  }
  function list(s) { return s ? s.split(',').map(wrap) : []; }
  function toNode(v) { return v instanceof Node ? v : document.createTextNode(String(v)); }

  // ---- Events ----
  class Event {
    constructor(type, init) {
      init = init || {};
      defineOwn(this, "isTrusted", { get: () => wasTrusted(this), enumerable: true });
      this.type = String(type);
      this.bubbles = !!init.bubbles;
      this.cancelable = !!init.cancelable;
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this.timeStamp = performance.now();
      this._stop = false;
      this._stopNow = false;
    }
    preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
    stopPropagation() { this._stop = true; }
    stopImmediatePropagation() { this._stop = true; this._stopNow = true; }
    // The old way: document.createEvent(kind) then initEvent/initCustomEvent.
    initEvent(type, bubbles, cancelable) { this.type = String(type); this.bubbles = !!bubbles; this.cancelable = !!cancelable; }
    initCustomEvent(type, bubbles, cancelable, detail) { this.initEvent(type, bubbles, cancelable); this.detail = detail === undefined ? null : detail; }
    get returnValue() { return !this.defaultPrevented; }
    set returnValue(v) { if (!v) this.preventDefault(); }
    get srcElement() { return this.target; }
    composedPath() { const p = []; for (let n = this.target; n; n = n instanceof ShadowRoot ? n.host : n.parentNode) p.push(n); if (p.length && p[p.length - 1] === document) p.push(window); return p; }
    get composed() { return true; }
  }
  class PromiseRejectionEvent extends Event {
    #promise; #reason; #composed;
    constructor(type, init) {
      if (arguments.length < 2 || typeof type === 'symbol') throw new TypeError('PromiseRejectionEvent requires type and eventInitDict');
      const eventType = nativeString(type);
      if (init != null && typeof init !== 'object' && typeof init !== 'function') throw new TypeError('PromiseRejectionEventInit must be a dictionary');
      const dict = init == null ? {} : init;
      const bubbles = !!dict.bubbles, cancelable = !!dict.cancelable, composed = !!dict.composed;
      const promise = dict.promise;
      if (promise === null || (typeof promise !== 'object' && typeof promise !== 'function')) throw new TypeError('PromiseRejectionEvent.promise must be an object');
      const reason = dict.reason;
      super(eventType, { bubbles, cancelable });
      this.#promise = promise; this.#reason = reason; this.#composed = composed;
    }
    get promise() { return this.#promise; }
    get reason() { return this.#reason; }
    get composed() { return this.#composed; }
  }
  for (const key of ['promise', 'reason']) {
    const d = Object.getOwnPropertyDescriptor(PromiseRejectionEvent.prototype, key);
    defineOwn(PromiseRejectionEvent.prototype, key, { ...d, enumerable: true });
  }
  defineOwn(PromiseRejectionEvent.prototype, Symbol.toStringTag, { value: 'PromiseRejectionEvent', configurable: true });
  class UIEvent extends Event {}
  class MouseEvent extends UIEvent {
    constructor(type, init) {
      super(type, init); init = init || {};
      this.button = init.button || 0; this.buttons = init.buttons || 0;
      this.clientX = init.clientX || 0; this.clientY = init.clientY || 0;
      this.screenX = this.clientX; this.screenY = this.clientY;
      this.movementX = init.movementX || 0; this.movementY = init.movementY || 0;
      this.ctrlKey = !!init.ctrlKey; this.shiftKey = !!init.shiftKey; this.altKey = !!init.altKey; this.metaKey = !!init.metaKey;
      this.relatedTarget = init.relatedTarget || null;
      this.detail = init.detail || 0;
      this.view = window;
    }
    get x() { return this.clientX; }
    get y() { return this.clientY; }
    get pageX() { return this.clientX + window.scrollX; }
    get pageY() { return this.clientY + window.scrollY; }
    // Relative to the target's box, as games with a canvas use them.
    get offsetX() { const t = this.target; return t && t.getBoundingClientRect ? this.clientX - t.getBoundingClientRect().left : this.clientX; }
    get offsetY() { const t = this.target; return t && t.getBoundingClientRect ? this.clientY - t.getBoundingClientRect().top : this.clientY; }
    getModifierState() { return false; }
  }
  class PointerEvent extends MouseEvent {
    constructor(type, init) {
      super(type, init); init = init || {};
      this.pointerId = init.pointerId || 1; this.pointerType = init.pointerType || 'mouse'; this.isPrimary = init.isPrimary !== false;
      this.width = 1; this.height = 1; this.pressure = this.buttons ? 0.5 : 0; this.tiltX = 0; this.tiltY = 0;
    }
    getCoalescedEvents() { return [this]; }
    getPredictedEvents() { return []; }
  }
  class WheelEvent extends MouseEvent {
    constructor(type, init) { super(type, init); init = init || {}; this.deltaX = init.deltaX || 0; this.deltaY = init.deltaY || 0; this.deltaZ = 0; this.deltaMode = init.deltaMode || 0; }
  }
  WheelEvent.DOM_DELTA_PIXEL = 0; WheelEvent.DOM_DELTA_LINE = 1; WheelEvent.DOM_DELTA_PAGE = 2;
  class InputEvent extends UIEvent { constructor(type, init) { super(type, init); init = init || {}; this.data = init.data === undefined ? null : init.data; this.inputType = init.inputType || ''; this.isComposing = false; } }
  class SubmitEvent extends Event { constructor(type, init) { super(type, init); this.submitter = (init && init.submitter) || null; } }
  class FocusEvent extends UIEvent { constructor(type, init) { super(type, init); this.relatedTarget = (init && init.relatedTarget) || null; } }
  class KeyboardEvent extends UIEvent {
    constructor(type, init) {
      super(type, init); init = init || {};
      this.key = init.key || ''; this.code = init.code || '';
      this.ctrlKey = !!init.ctrlKey; this.shiftKey = !!init.shiftKey; this.altKey = !!init.altKey; this.metaKey = !!init.metaKey;
      this.repeat = !!init.repeat;
    }
  }
  class CustomEvent extends Event { constructor(type, init) { super(type, init); this.detail = init && init.detail !== undefined ? init.detail : null; } }
  // The rest of the standard event interfaces. Sites name them as values even when they
  // never fire (YouTube's decorators list `AnimationEvent` as a parameter type, so its
  // whole app stopped at a ReferenceError and the page stayed blank).
  function eventKind(name, base, fields) {
    const k = class extends base {
      constructor(type, init) {
        super(type, init); init = init || {};
        for (const f in fields) this[f] = init[f] !== undefined ? init[f] : fields[f];
      }
    };
    defineOwn(k, 'name', { value: name, configurable: true });
    return k;
  }
  const AnimationEvent = eventKind('AnimationEvent', Event, { animationName: '', elapsedTime: 0, pseudoElement: '' });
  const TransitionEvent = eventKind('TransitionEvent', Event, { propertyName: '', elapsedTime: 0, pseudoElement: '' });
  const ErrorEvent = eventKind('ErrorEvent', Event, { message: '', filename: '', lineno: 0, colno: 0, error: null });
  const HashChangeEvent = eventKind('HashChangeEvent', Event, { oldURL: '', newURL: '' });
  const PopStateEvent = eventKind('PopStateEvent', Event, { state: null });
  const PageTransitionEvent = eventKind('PageTransitionEvent', Event, { persisted: false });
  const StorageEvent = eventKind('StorageEvent', Event, { key: null, oldValue: null, newValue: null, url: '', storageArea: null });
  const ProgressEvent = eventKind('ProgressEvent', Event, { lengthComputable: false, loaded: 0, total: 0 });
  const BeforeUnloadEvent = eventKind('BeforeUnloadEvent', Event, {});
  const SecurityPolicyViolationEvent = eventKind('SecurityPolicyViolationEvent', Event, { blockedURI: '', violatedDirective: '', effectiveDirective: '', originalPolicy: '', disposition: 'enforce', statusCode: 0 });
  const FormDataEvent = eventKind('FormDataEvent', Event, { formData: null });
  const ToggleEvent = eventKind('ToggleEvent', Event, { oldState: '', newState: '' });
  const TrackEvent = eventKind('TrackEvent', Event, { track: null });
  const MediaQueryListEvent = eventKind('MediaQueryListEvent', Event, { media: '', matches: false });
  const DeviceOrientationEvent = eventKind('DeviceOrientationEvent', Event, { alpha: null, beta: null, gamma: null, absolute: false });
  const DeviceMotionEvent = eventKind('DeviceMotionEvent', Event, { acceleration: null, accelerationIncludingGravity: null, rotationRate: null, interval: 0 });
  const GamepadEvent = eventKind('GamepadEvent', Event, { gamepad: null });
  const CompositionEvent = eventKind('CompositionEvent', UIEvent, { data: '' });
  const TouchEvent = eventKind('TouchEvent', UIEvent, { touches: [], targetTouches: [], changedTouches: [], ctrlKey: false, shiftKey: false, altKey: false, metaKey: false });
  const ClipboardEvent = eventKind('ClipboardEvent', Event, { clipboardData: null });
  const DragEvent = eventKind('DragEvent', MouseEvent, { dataTransfer: null });

  class EventTarget {
    addEventListener(type, fn, opts) {
      if (this == null) return globalThis.addEventListener(type, fn, opts);
      if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
      const l = this._listeners || (this._listeners = {});
      const arr = l[type] || (l[type] = []);
      const once = typeof opts === 'object' && opts !== null && !!opts.once;
      if (!arr.some(x => x.fn === fn)) arr.push({ fn, once });
      if (type === 'click' && this instanceof Element) H(OP.CLICKABLE, this._id);
    }
    removeEventListener(type, fn) {
      if (this == null) return globalThis.removeEventListener(type, fn);
      const arr = this._listeners && this._listeners[type];
      if (arr) { const i = arr.findIndex(x => x.fn === fn); if (i >= 0) arr.splice(i, 1); }
    }
    dispatchEvent(ev) {
      untrust(ev);
      if (this == null) return globalThis.dispatchEvent(ev);
      // A click runs its target's activation behaviour (checkboxes, submit buttons, labels).
      if (ev.type === 'click' && this.nodeType === 1 && !ev._activating && !ISOLATED) { ev._activating = true; return activate(this, ev); }
      return this._dispatch(ev);
    }
    _dispatch(ev) {
      ev.target = this;
      const path = [];
      for (let n = this; n; n = n === document ? window : n === window ? null : n instanceof ShadowRoot ? n.host : n.parentNode) path.push(n);
      if (path[path.length - 1] !== window && this !== window) { /* detached: no window */ }
      for (let i = 0; i < path.length; i++) {
        const n = path[i];
        if (i > 0 && !ev.bubbles) break;
        ev.currentTarget = n;
        invoke(n, ev);
        if (ev._stop) break;
      }
      ev.currentTarget = null;
      return !ev.defaultPrevented;
    }
  }
  function invoke(n, ev) {
    const arr = n._listeners && n._listeners[ev.type];
    if (arr) {
      for (const x of arr.slice()) {
        if (x.once) n.removeEventListener(ev.type, x.fn);
        try { typeof x.fn === 'function' ? x.fn.call(n, ev) : x.fn.handleEvent(ev); } catch (e) { report(e); }
        if (ev._stopNow) return;
      }
    }
    // Handler properties (el.onclick = fn) and attributes (onclick="...").
    const prop = n['on' + ev.type];
    if (typeof prop === 'function') {
      try { if (prop.call(n, ev) === false) ev.preventDefault(); } catch (e) { report(e); }
    } else if (n instanceof Element) {
      const code = n.getAttribute('on' + ev.type);
      if (code) {
        try { if (new Function('event', code).call(n, ev) === false) ev.preventDefault(); } catch (e) { report(e); }
      }
    }
  }
  let reporting = false;
  // Scripts a page makes (createElement) run when they join the document, as in other
  // browsers: inline text at once, `src` once fetched (then 'load' or 'error'). Scripts
  // that arrive as markup (innerHTML) do not run.
  let freshScripts = 0;
  function runCode(el, code) {
    const prev = document.currentScript;
    document.currentScript = el;
    try { (0, intrinsicEval)(code); } catch (e) { report(e); } finally { document.currentScript = prev; }
  }
  function runScript(el) {
    el._sxFresh = false; freshScripts--;
    const type = (el.getAttribute('type') || '').trim().toLowerCase(), module = type === 'module';
    if ((type && !module && !/javascript|ecmascript/.test(type)) || el.hasAttribute('nomodule')) return;
    const src = el.getAttribute('src');
    if (src === null) { if (!module) runCode(el, el.textContent); return; }
    const url = resolveUrl(src);
    const done = ok => setTimeout(() => el.dispatchEvent(new Event(ok ? 'load' : 'error')), 0);
    if (module) { import(url).then(() => done(true), e => { report(e); done(false); }); return; }
    // A classic script is a browser resource, not page-readable fetch data.
    // The host evaluates it directly and sends a completion event afterwards.
    if (H(OP.CLASSIC_SCRIPT, '' + el._id) === null) done(false);
  }
  function report(e) {
    log(2, [e && e.stack ? e.name + ': ' + e.message + '\n' + e.stack : e]);
    notifyError(e, e && e.message !== undefined ? String(e.message) : String(e));
  }
  function notifyError(e, message) {
    // window.onerror and 'error' listeners hear about it too (not about their own errors).
    if (reporting) return;
    reporting = true;
    try {
      if (typeof window.onerror === 'function') window.onerror(message, '', 0, 0, e);
      const ev = new Event('error'); ev.error = e; ev.message = message; ev.filename = ''; ev.lineno = 0; ev.colno = 0;
      const arr = window._listeners && window._listeners.error;
      if (arr) for (const x of arr.slice()) { try { typeof x.fn === 'function' ? x.fn.call(window, ev) : x.fn.handleEvent(ev); } catch (_) {} }
    } catch (_) {} finally { reporting = false; }
  }

  // ---- Mutation observers ----
  // Every change a page script makes goes through the node methods here, which queue a
  // record for each observer watching that part of the tree; the records arrive in a
  // microtask, as in other browsers. (Changes the browser makes itself, such as the
  // page loading, are not reported.)
  const mutationRegs = [];
  const mutationPending = new Set();
  let mutationQueued = false;
  // Whether a change must be recorded: an observer here, or in another world.
  function mutWatched() { return mutationRegs.length > 0 || (worldOthers ? worldOthers() : false); }
  function mutation(type, target, r) {
    // Other worlds' observers hear of it too, by node id.
    if (worldOthers && worldOthers()) {
      const ids = a => Array.prototype.map.call(a || [], n => n._id).join(',');
      worldPost(JSON.stringify({ t: type, g: target._id, a: ids(r.addedNodes), r: ids(r.removedNodes), p: r.previousSibling ? r.previousSibling._id : '',
        n: r.nextSibling ? r.nextSibling._id : '', an: r.attributeName === undefined ? null : r.attributeName, o: r.oldValue === undefined ? null : r.oldValue }));
    }
    observed(type, target, r);
  }
  // A change another world made, as its record arrived here.
  function mutationFrom(text) {
    let m;
    try { m = JSON.parse(text); } catch (e) { return; }
    const target = wrap(m.g);
    if (!target) return;
    const nodes = t => (t ? String(t).split(',') : []).map(wrap).filter(Boolean);
    observed(m.t, target, { addedNodes: nodes(m.a), removedNodes: nodes(m.r), previousSibling: m.p !== '' ? wrap(m.p) : null,
      nextSibling: m.n !== '' ? wrap(m.n) : null, attributeName: m.an === null ? undefined : m.an, oldValue: m.o === null ? undefined : m.o });
  }
  function observed(type, target, r) {
    if (!mutationRegs.length) return;
    const hit = new Map();
    for (const reg of mutationRegs) {
      const o = reg.o;
      if (reg.target !== target && !(o.subtree && reg.target.contains(target))) continue;
      if (type === 'childList' ? !o.childList : type === 'attributes' ? !o.attributes || (o.attributeFilter && !o.attributeFilter.includes(r.attributeName)) : !o.characterData) continue;
      const old = type === 'attributes' ? o.attributeOldValue : type === 'characterData' ? o.characterDataOldValue : false;
      hit.set(reg.mo, hit.get(reg.mo) || !!old);
    }
    for (const [mo, old] of hit) {
      mo._records.push({ type, target, addedNodes: r.addedNodes || [], removedNodes: r.removedNodes || [], previousSibling: r.previousSibling || null,
        nextSibling: r.nextSibling || null, attributeName: r.attributeName === undefined ? null : r.attributeName, attributeNamespace: null,
        oldValue: old && r.oldValue !== undefined ? r.oldValue : null });
      mutationPending.add(mo);
    }
    if (hit.size && !mutationQueued) { mutationQueued = true; Promise.resolve().then(deliverMutations); }
  }
  function deliverMutations() {
    mutationQueued = false;
    const mos = [...mutationPending]; mutationPending.clear();
    for (const mo of mos) {
      const rs = mo.takeRecords();
      if (rs.length) { try { mo._cb.call(mo, rs, mo); } catch (e) { report(e); } }
    }
  }
  // Records for a change that replaces all of `n`'s children (innerHTML, textContent).
  function replacingChildren(n, change) {
    if (!mutWatched()) return change();
    const removedNodes = n.childNodes;
    change();
    const addedNodes = n.childNodes;
    if (removedNodes.length || addedNodes.length) mutation('childList', n, { addedNodes, removedNodes });
  }
  // A custom element's callbacks as it leaves the page.
  function disconnected(root) {
    if (!customByName.size || root.nodeType !== 1) return;
    for (const el of [root, ...root.querySelectorAll('*')]) if (el._sxConnected) {
      el._sxConnected = false;
      if (typeof el.disconnectedCallback === 'function') { try { el.disconnectedCallback(); } catch (e) { report(e); } }
    }
  }
  function attributeChanged(el, name, old, value) {
    const obs = el.constructor && el.constructor.observedAttributes;
    if (typeof el.attributeChangedCallback !== 'function' || !obs || !customByClass.has(el.constructor)) return;
    if (![...obs].includes(name)) return;
    try { el.attributeChangedCallback(name, old, value); } catch (e) { report(e); }
  }

  // ---- Nodes ----
  let nodeRemove, nodeInsert;
  const realShadows = new WeakSet();
  function kids(n) { if (n instanceof HTMLTemplateElement && !n._sxContent) n.content; const c = list(H(OP.CHILDREN, n._id)); return n._shadow ? c.filter(x => x !== n._shadow) : c; }
  function parentOf(n) { return n._id === undefined ? null : wrap(H(OP.PARENT, n._id)); }
  class Node extends EventTarget {
    constructor(id) { super(); this._id = id; }
    get nodeType() { return 1; }
    get ownerDocument() { return document; }
    get baseURI() { return document.baseURI; }
    // These read the tree itself, never another overridable property: ShadyDOM
    // (YouTube) copies them as the "native" accessors and then gives shadow roots
    // and hosts their own childNodes, so a getter built on this.childNodes walked
    // ShadyDOM's logical tree instead of the real one and drew nothing.
    get parentNode() { return parentOf(this); }
    get parentElement() { const p = parentOf(this); return p && p.nodeType === 1 ? p : null; }
    get childNodes() { return kids(this); }
    get firstChild() { return kids(this)[0] || null; }
    get lastChild() { const c = kids(this); return c[c.length - 1] || null; }
    hasChildNodes() { return kids(this).length > 0; }
    _sibling(d, elementsOnly) {
      const p = parentOf(this); if (!p) return null;
      const c = kids(p);
      const index = c.indexOf(this);
      if (index < 0) return null;
      for (let i = index + d; i >= 0 && i < c.length; i += d) {
        if (!elementsOnly || c[i].nodeType === 1) return c[i];
      }
      return null;
    }
    get nextSibling() { return this._sibling(1, false); }
    get previousSibling() { return this._sibling(-1, false); }
    get isConnected() { for (let n = this; n; n = realShadows.has(n) ? n.host : parentOf(n)) if (n === document) return true; return false; }
    get textContent() { return H(OP.GET_TEXT, this._id); }
    set textContent(v) {
      v = v === null || v === undefined ? '' : String(v);
      if (this.nodeType === 3) {
        const old = mutWatched() ? H(OP.GET_TEXT, this._id) : null;
        H(OP.SET_TEXT, this._id, v);
        mutation('characterData', this, { oldValue: old });
        return;
      }
      if (customByName.size) for (const c of this.childNodes) disconnected(c);
      replacingChildren(this, () => H(OP.SET_TEXT, this._id, v));
      keepShadow(this);
    }
    get nodeValue() { return null; }
    set nodeValue(v) {}
    appendChild(c) { return nodeInsert.call(this, c, null); }
    insertBefore(c, ref) {
      if (c instanceof DocumentFragment && !realShadows.has(c)) { for (const k of list(H(OP.CHILDREN, c._id))) nodeInsert.call(this, k, ref); return c; }
      if (ref === undefined) ref = null;
      if (ref === c) return c;
      if (c.contains(this) || (this instanceof ShadowRoot && c.contains(this.host))) throw domError('The new child element contains the parent.', 'HierarchyRequestError');
      if (ref && ref.parentNode !== this) throw domError('The node before which the new node is to be inserted is not a child of this node.', 'NotFoundError');
      const old = c.parentNode;
      const watched = mutWatched();
      // The DOM's own removal: a page or polyfill (ShadyDOM) may have replaced the
      // parent's removeChild with its own bookkeeping.
      if (old && (watched || customByName.size)) nodeRemove.call(old, c);
      const prev = watched ? (ref ? ref.previousSibling : this.lastChild) : null;
      check(H(OP.INSERT, this._id, c._id, ref ? ref._id : ''));
      if (customByName.size && c.nodeType === 1 && c.isConnected) connected(c);
      mutation('childList', this, { addedNodes: [c], previousSibling: prev, nextSibling: ref });
      if (freshScripts && c.nodeType === 1 && c.isConnected) for (const sc of c.localName === 'script' ? [c] : c.querySelectorAll('script')) if (sc._sxFresh) runScript(sc);
      return c;
    }
    removeChild(c) {
      if (!c || c.parentNode !== this) throw domError('The node to be removed is not a child of this node.', 'NotFoundError');
      const r = mutWatched() ? { removedNodes: [c], previousSibling: c.previousSibling, nextSibling: c.nextSibling } : null;
      const was = customByName.size && c.isConnected;
      H(OP.DETACH, c._id);
      if (was) disconnected(c);
      if (r) mutation('childList', this, r);
      return c;
    }
    replaceChild(n, old) { this.insertBefore(n, old); return this.removeChild(old); }
    contains(o) { return o === this || (o instanceof Node && o._id !== undefined && this._id !== undefined && (+H(OP.POSITION, this._id, o._id) & 16) !== 0); }
    cloneNode(deep) {
      if (this.nodeType === 3) return document.createTextNode(this.data);
      const holder = document.createElement('div');
      holder.innerHTML = this.outerHTML;
      const c = holder.firstChild;
      if (c) { H(OP.DETACH, c._id); if (!deep) c.textContent = ''; }
      // Templates keep their content in a fragment (see HTMLTemplateElement), which
      // markup leaves out: copy each one the page has read into its twin.
      if (c && deep && this.nodeType === 1) {
        const from = this.localName === 'template' ? [this] : this.querySelectorAll('template');
        if (from.length) {
          const to = c.localName === 'template' ? [c] : c.querySelectorAll('template');
          for (let i = 0; i < from.length && i < to.length; i++) {
            const f = from[i]._sxContent;
            if (f && to[i] !== from[i]) to[i].content.appendChild(f.cloneNode(true));
          }
        }
        upgradeTree(c);
      }
      return c;
    }
    getRootNode(o) { let n = this; for (;;) { while (n.parentNode) n = n.parentNode; if (o && o.composed && n instanceof ShadowRoot) n = n.host; else return n; } }
    isSameNode(o) { return this === o; }
    isEqualNode(o) { return !!o && o.nodeType === this.nodeType && (this.nodeType === 1 ? this.outerHTML === o.outerHTML : this.textContent === o.textContent); }
    compareDocumentPosition(o) {
      if (o === this) return 0;
      if (!(o instanceof Node)) throw new TypeError('compareDocumentPosition needs a Node');
      // One host call; listing the document here made jQuery's sorts quadratic.
      if (this._id === undefined || o._id === undefined) return 1 | 32 | (this === document ? 4 : 2);
      return +H(OP.POSITION, this._id, o._id);
    }
  }
  nodeRemove = Node.prototype.removeChild; nodeInsert = Node.prototype.insertBefore;
  // Inserting into a host never puts nodes before its (flattened) shadow root, and
  // replacing all its children keeps the shadow root.
  function keepShadow(n) {
    const sh = n._shadow;
    if (!sh || H(OP.PARENT, sh._id) === String(n._id)) return;
    const first = H(OP.CHILDREN, n._id).split(',')[0];
    H(OP.INSERT, n._id, sh._id, first || '');
  }
  class CharacterData extends Node {
    get data() { return this.textContent; }
    set data(v) { this.textContent = v; }
    get nodeValue() { return this.data; }
    set nodeValue(v) { this.data = v; }
    get length() { return this.data.length; }
    appendData(s) { this.data += String(s); }
    substringData(o, n) { return this.data.substr(o, n); }
    remove() { const p = this.parentNode; if (p) p.removeChild(this); }
    before(...xs) { const p = this.parentNode; if (p) for (const x of xs) p.insertBefore(toNode(x), this); }
    after(...xs) { const p = this.parentNode; if (!p) return; const next = this.nextSibling; for (const x of xs) p.insertBefore(toNode(x), next); }
    replaceWith(...xs) { this.before(...xs); this.remove(); }
    get nextElementSibling() { return this._sibling(1, true); }
    get previousElementSibling() { return this._sibling(-1, true); }
  }
  // The node type and position constants, on the class and its instances
  // (`n.nodeType === Node.ELEMENT_NODE`).
  for (const [k, v] of Object.entries({ ELEMENT_NODE: 1, ATTRIBUTE_NODE: 2, TEXT_NODE: 3, CDATA_SECTION_NODE: 4, ENTITY_REFERENCE_NODE: 5,
    ENTITY_NODE: 6, PROCESSING_INSTRUCTION_NODE: 7, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10, DOCUMENT_FRAGMENT_NODE: 11,
    NOTATION_NODE: 12, DOCUMENT_POSITION_DISCONNECTED: 1, DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4,
    DOCUMENT_POSITION_CONTAINS: 8, DOCUMENT_POSITION_CONTAINED_BY: 16, DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32 })) {
    Object.defineProperty(Node, k, { value: v, enumerable: true });
    Object.defineProperty(Node.prototype, k, { value: v, enumerable: true });
  }
  class Text extends CharacterData {
    constructor(text, id) {
      super(id === undefined ? +H(OP.CREATE_TEXT, text === undefined ? '' : String(text)) : id);
      if (id === undefined) nodes.set(this._id, this);
    }
    get nodeType() { return 3; }
    get nodeName() { return '#text'; }
    get wholeText() { return this.data; }
  }
  // A comment is an empty text node in the page; its words stay here and are never drawn.
  class Comment extends Text {
    constructor(text) { super(''); this._c = text === undefined ? '' : String(text); }
    get nodeType() { return 8; }
    get nodeName() { return '#comment'; }
    get data() { return this._c; }
    set data(v) { this._c = String(v); }
    get textContent() { return this._c; }
    set textContent(v) { this._c = String(v); }
    cloneNode() { return new Comment(this._c); }
  }
  class CDATASection extends Text {}
  class ProcessingInstruction extends CharacterData {}

  // Shared by Element, Document and DocumentFragment.
  const ParentMixin = {
    get children() { return kids(this).filter(n => n.nodeType === 1); },
    get childElementCount() { return this.children.length; },
    get firstElementChild() { return this.children[0] || null; },
    get lastElementChild() { const c = this.children; return c[c.length - 1] || null; },
    querySelector(s) { return wrap(check(H(OP.QUERY, this._id, String(s), '0'))); },
    querySelectorAll(s) { return list(check(H(OP.QUERY, this._id, String(s), '1'))); },
    getElementsByTagName(t) {
      const tag = String(t).toLowerCase();
      // A plain name is a type selector the host matches, so only matches get wrapped;
      // other names (yt:player) are literal and compared here.
      if (tag === '*' || /^[a-z][a-z0-9-]*$/.test(tag)) return this.querySelectorAll(tag);
      return this.querySelectorAll('*').filter(n => n.localName === tag);
    },
    getElementsByClassName(c) { return this.querySelectorAll(String(c).trim().split(/\s+/).map(x => '.' + x).join('')); },
    append(...xs) { for (const x of xs) this.appendChild(toNode(x)); },
    prepend(...xs) { const f = this.firstChild; for (const x of xs) this.insertBefore(toNode(x), f); },
    replaceChildren(...xs) { this.textContent = ''; this.append(...xs); },
  };
  function mix(cls, obj) { Object.defineProperties(cls.prototype, Object.getOwnPropertyDescriptors(obj)); }

  class DOMTokenList {
    constructor(el, attr) { this._el = el; this._attr = attr; }
    _get() { return (this._el.getAttribute(this._attr) || '').split(/\s+/).filter(Boolean); }
    _set(a) { this._el.setAttribute(this._attr, a.join(' ')); }
    get length() { return this._get().length; }
    get value() { return this._el.getAttribute(this._attr) || ''; }
    item(i) { return this._get()[i] || null; }
    contains(t) { return this._get().includes(t); }
    add(...ts) { const a = this._get(); for (const t of ts) if (!a.includes(t)) a.push(t); this._set(a); }
    remove(...ts) { this._set(this._get().filter(x => !ts.includes(x))); }
    toggle(t, force) {
      const has = this.contains(t);
      const want = force === undefined ? !has : !!force;
      if (want && !has) this.add(t); else if (!want && has) this.remove(t);
      return want;
    }
    replace(a, b) { const l = this._get(); const i = l.indexOf(a); if (i < 0) return false; l[i] = b; this._set(l); return true; }
    forEach(f, t) { this._get().forEach(f, t); }
    [Symbol.iterator]() { return this._get()[Symbol.iterator](); }
    toString() { return this.value; }
  }

  function camelToKebab(p) { return p.startsWith('--') ? p : p.replace(/[A-Z]/g, m => '-' + m.toLowerCase()).replace(/^webkit-/, '-webkit-'); }
  function parseStyle(s) {
    const out = new Map();
    for (const part of (s || '').split(';')) {
      const i = part.indexOf(':');
      if (i > 0) out.set(part.slice(0, i).trim().toLowerCase(), part.slice(i + 1).trim());
    }
    return out;
  }
  function styleFor(el) {
    const read = () => parseStyle(el.getAttribute('style'));
    const write = m => { const s = [...m].map(([k, v]) => k + ': ' + v).join('; '); if (s) el.setAttribute('style', s); else el.removeAttribute('style'); };
    const api = {
      getPropertyValue: p => read().get(String(p).toLowerCase()) || '',
      setProperty: (p, v) => { const m = read(); p = String(p).toLowerCase(); if (v === null || v === '') m.delete(p); else m.set(p, String(v)); write(m); },
      removeProperty: p => { const m = read(); p = String(p).toLowerCase(); const old = m.get(p) || ''; m.delete(p); write(m); return old; },
    };
    return new Proxy(api, {
      get(t, p) {
        if (typeof p !== 'string') return undefined;
        if (p in t) return t[p];
        if (p === 'cssText') return el.getAttribute('style') || '';
        if (p === 'length') return read().size;
        return read().get(camelToKebab(p)) || '';
      },
      set(t, p, v) {
        if (typeof p !== 'string') return true;
        if (p === 'cssText') { el.setAttribute('style', String(v)); return true; }
        api.setProperty(camelToKebab(p), v === null || v === undefined ? '' : typeof v === 'number' ? String(v) : String(v));
        return true;
      },
    });
  }
  function datasetFor(el) {
    const key = p => 'data-' + camelToKebab(p);
    return new Proxy({}, {
      get(t, p) { if (typeof p !== 'string') return undefined; const v = el.getAttribute(key(p)); return v === null ? undefined : v; },
      set(t, p, v) { if (typeof p === 'string') el.setAttribute(key(p), String(v)); return true; },
      deleteProperty(t, p) { if (typeof p === 'string') el.removeAttribute(key(p)); return true; },
      has(t, p) { return typeof p === 'string' && el.hasAttribute(key(p)); },
    });
  }

  class Element extends Node {
    constructor(id, tag) {
      // `new MyElement()` for a defined custom element, or its upgrade by `wrap`.
      if (id === undefined) {
        const def = upgrading || (customByClass.get(new.target) && { id: +check(H(OP.CREATE_ELEMENT, customByClass.get(new.target))), tag: customByClass.get(new.target).toUpperCase() });
        upgrading = null;
        if (def && def.existing) return def.existing;
        if (def) { id = def.id; tag = def.tag; }
      }
      super(id); this._tag = tag;
      if (id !== undefined) nodes.set(id, this);
    }
    get nodeName() { return this._tag; }
    get tagName() { return this._tag; }
    get localName() { return this._tag.toLowerCase(); }
    get namespaceURI() { return HTML_NS; }
    get prefix() { return null; }
    getAttribute(n) { return H(OP.GET_ATTR, this._id, String(n)); }
    setAttribute(n, v) {
      n = String(n); v = String(v);
      const watched = mutWatched() || customByName.size;
      const old = watched ? this.getAttribute(n) : null;
      check(H(OP.SET_ATTR, this._id, n, v));
      if (watched) { mutation('attributes', this, { attributeName: n, oldValue: old }); attributeChanged(this, n, old, v); }
      if (this instanceof HTMLImageElement && n.toLowerCase() === 'src') pictureAsked(this, v);
    }
    removeAttribute(n) {
      n = String(n);
      const watched = mutWatched() || customByName.size;
      const old = watched ? this.getAttribute(n) : null;
      H(OP.REMOVE_ATTR, this._id, n);
      if (watched && old !== null) { mutation('attributes', this, { attributeName: n, oldValue: old }); attributeChanged(this, n, old, null); }
    }
    setAttributeNS(ns, n, v) { this.setAttribute(String(n).replace(/^\w+:/, ''), v); }
    getAttributeNS(ns, n) { return this.getAttribute(n); }
    removeAttributeNS(ns, n) { this.removeAttribute(n); }
    hasAttributeNS(ns, n) { return this.hasAttribute(n); }
    hasAttributes() { return this.getAttributeNames().length > 0; }
    hasAttribute(n) { return this.getAttribute(n) !== null; }
    toggleAttribute(n, force) {
      const has = this.hasAttribute(n); const want = force === undefined ? !has : !!force;
      if (want && !has) this.setAttribute(n, ''); else if (!want && has) this.removeAttribute(n);
      return want;
    }
    getAttributeNames() { const s = H(OP.ATTR_NAMES, this._id); return s ? s.split('\n') : []; }
    // A snapshot NamedNodeMap: a list of { name, value } with its lookup methods
    // (YouTube's Wiz components ask attributes.getNamedItem).
    get attributes() {
      const el = this, list = this.getAttributeNames().map(name => ({ name, localName: name, value: this.getAttribute(name), ownerElement: el, namespaceURI: null, prefix: null, specified: true }));
      const named = n => list.find(a => a.name === String(n).toLowerCase()) || list.find(a => a.name === String(n)) || null;
      defineOwn(list, 'getNamedItem', { value: named });
      defineOwn(list, 'getNamedItemNS', { value: (ns, n) => named(n) });
      defineOwn(list, 'item', { value: i => list[i] || null });
      defineOwn(list, 'setNamedItem', { value: a => { const old = named(a.name); el.setAttribute(a.name, a.value); return old; } });
      defineOwn(list, 'removeNamedItem', { value: n => { const old = named(n); if (!old) throw domError('No such attribute', 'NotFoundError'); el.removeAttribute(n); return old; } });
      for (const a of list) if (!/^\d/.test(a.name) && !(a.name in list)) defineOwn(list, a.name, { value: a, configurable: true });
      return list;
    }
    get id() { return this.getAttribute('id') || ''; }
    set id(v) { this.setAttribute('id', v); }
    get className() { return this.getAttribute('class') || ''; }
    set className(v) { this.setAttribute('class', v); }
    get classList() { return this._classList || (this._classList = new DOMTokenList(this, 'class')); }
    get style() { return this._style || (this._style = styleFor(this)); }
    set style(v) { this.setAttribute('style', v); }
    get dataset() { return this._dataset || (this._dataset = datasetFor(this)); }
    get innerHTML() {
      const s = H(OP.GET_HTML, this._id, '0');
      return this._shadow ? s.slice(H(OP.GET_HTML, this._shadow._id, '1').length) : s;
    }
    set innerHTML(v) {
      if (customByName.size) for (const c of this.childNodes) disconnected(c);
      replacingChildren(this, () => H(OP.SET_HTML, this._id, String(v)));
      keepShadow(this);
      if (customByName.size) { if (this.isConnected) connected(this); else upgradeTree(this); }
    }
    get outerHTML() {
      const s = H(OP.GET_HTML, this._id, '1');
      if (!this._shadow) return s;
      const sh = H(OP.GET_HTML, this._shadow._id, '1'), i = s.indexOf(sh);
      return i < 0 ? s : s.slice(0, i) + s.slice(i + sh.length);
    }
    set outerHTML(v) {
      const p = this.parentNode;
      if (!p) return;
      const holder = document.createElement('div');
      holder.innerHTML = String(v);
      for (const k of holder.childNodes) p.insertBefore(k, this);
      p.removeChild(this);
    }
    get innerText() { return this.textContent; }
    set innerText(v) { this.textContent = v; }
    get nextElementSibling() { return this._sibling(1, true); }
    get previousElementSibling() { return this._sibling(-1, true); }
    insertAdjacentHTML(where, html) {
      const holder = document.createElement('div');
      holder.innerHTML = html;
      const kids = holder.childNodes;
      const w = String(where).toLowerCase();
      for (const k of kids) {
        if (w === 'beforebegin') this.parentNode && this.parentNode.insertBefore(k, this);
        else if (w === 'afterbegin') this.insertBefore(k, this.firstChild);
        else if (w === 'beforeend') this.appendChild(k);
        else if (w === 'afterend') this.parentNode && this.parentNode.insertBefore(k, this.nextSibling);
      }
    }
    insertAdjacentElement(where, el) { this.insertAdjacentHTML(where, ''); return el; }
    remove() { const p = this.parentNode; if (p) p.removeChild(this); else H(OP.DETACH, this._id); }
    before(...xs) { const p = this.parentNode; if (p) for (const x of xs) p.insertBefore(toNode(x), this); }
    after(...xs) { const p = this.parentNode; if (!p) return; const next = this.nextSibling; for (const x of xs) p.insertBefore(toNode(x), next); }
    replaceWith(...xs) { this.before(...xs); this.remove(); }
    matches(sel) { return check(H(OP.MATCHES, this._id, String(sel))) === '1'; }
    closest(sel) { sel = String(sel); for (let n = this; n && n.nodeType === 1; n = n.parentNode) if (n.matches(sel)) return n; return null; }
    getBoundingClientRect() {
      const [x, y, w, h] = H(OP.RECT, this._id).split(',').map(Number);
      return new DOMRect(x, y - window.scrollY, w, h);
    }
    getClientRects() { return [this.getBoundingClientRect()]; }
    get offsetWidth() { return this.getBoundingClientRect().width; }
    get offsetHeight() { return this.getBoundingClientRect().height; }
    get offsetLeft() { return this.getBoundingClientRect().left; }
    get offsetTop() { return this.getBoundingClientRect().top + window.scrollY; }
    get clientWidth() { return this.offsetWidth; }
    get clientHeight() { return this.offsetHeight; }
    get scrollTop() { return 0; }
    set scrollTop(v) {}
    scrollIntoView() {}
    focus() { setFocus(this); }
    blur() { if (document._active === this) setFocus(null); }
    click() { this.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 })); }
    setPointerCapture() { mouse.capture = this; }
    releasePointerCapture() { if (mouse.capture === this) mouse.capture = null; }
    hasPointerCapture() { return mouse.capture === this; }
    requestPointerLock() { mouse.lock = this; document.pointerLockElement = this; document.dispatchEvent(new Event('pointerlockchange')); }
    // Shadow DOM, flattened: the shadow root is a real element (display: contents) that
    // is the host's first child in the browser's tree, hidden from the host's children
    // here. Its styles apply page-wide and slotted children draw after it.
    attachShadow(init) {
      if (this._shadow) throw domError('Shadow root cannot be created on a host which already hosts a shadow tree.', 'NotSupportedError');
      if (!init || (init.mode !== 'open' && init.mode !== 'closed')) throw new TypeError("Failed to execute 'attachShadow': mode must be 'open' or 'closed'");
      const r = new ShadowRoot(this, init);
      this._shadow = r;
      keepShadow(this);
      return r;
    }
    get shadowRoot() { return this._shadow && this._shadow.mode === 'open' ? this._shadow : null; }
    get assignedSlot() { return null; }
    get slot() { return this.getAttribute('slot') || ''; }
    set slot(v) { this.setAttribute('slot', v); }
    animate(frames, opts) { const a = new Animation(new KeyframeEffect(this, frames, opts)); a.play(); return a; }
    getAnimations() { return (this._anims || []).filter(a => a.playState === 'running' || a.playState === 'paused'); }
    requestFullscreen() {
      return this.localName === 'video' ? askVideoFullscreen(this, true)
        : Promise.reject(domError('Full screen is not available.', 'NotAllowedError'));
    }
    computedStyleMap() { return new Map(); }
    scrollTo() {}
    scrollBy() {}
  }
  mix(Element, ParentMixin);
  // el.onclick = fn makes the element clickable, as addEventListener does.
  Object.defineProperty(Element.prototype, 'onclick', {
    get() { return this._onclick || null; },
    set(fn) { this._onclick = typeof fn === 'function' ? fn : null; if (this._onclick) H(OP.CLICKABLE, this._id); },
    configurable: true,
  });
  class HTMLElement extends Element {
    get hidden() { return this.hasAttribute('hidden'); }
    set hidden(v) { this.toggleAttribute('hidden', !!v); }
    get title() { return this.getAttribute('title') || ''; }
    set title(v) { this.setAttribute('title', v); }
    get tabIndex() { return +(this.getAttribute('tabindex') || 0); }
    set tabIndex(v) { this.setAttribute('tabindex', String(v | 0)); }
  }
  function reflect(cls, props) {
    for (const p of props) Object.defineProperty(cls.prototype, p, {
      get() { return this.getAttribute(p.toLowerCase()) || ''; },
      set(v) { this.setAttribute(p.toLowerCase(), v); },
      configurable: true,
    });
  }
  class HTMLAnchorElement extends HTMLElement {
    get href() { const h = this.getAttribute('href'); return h === null ? '' : resolveUrl(h); }
    set href(v) { this.setAttribute('href', v); }
    toString() { return this.href; }
  }
  // The URL parts of a link (pathname, search, ...), read and written through its
  // href, as sites use an <a> to parse URLs (YouTube's router does).
  for (const part of ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin', 'username', 'password']) {
    Object.defineProperty(HTMLAnchorElement.prototype, part, {
      get() { let u; try { u = new URL(this.href); } catch (_) { return part === 'origin' ? 'null' : ''; } return u[part]; },
      set(v) { if (part === 'origin') return; let u; try { u = new URL(this.href); } catch (_) { return; } u[part] = v; this.setAttribute('href', u.href); },
      configurable: true, enumerable: true,
    });
  }
  reflect(HTMLAnchorElement, ['target', 'rel', 'download']);
  // Pictures as the browser loaded them, by `src` as written: [ok, width, height].
  // Elements hear `load` (or `error`) when theirs lands; sites show a picture only
  // then (YouTube keeps each one hidden until its load event).
  const pictureState = new Map();
  const pictureWaiting = new Map();
  function pictureAsked(img, src) {
    if (!src) return;
    const st = pictureState.get(src);
    if (st) { setTimeout(() => { if (img.getAttribute('src') === src) img.dispatchEvent(new Event(st[0] ? 'load' : 'error')); }, 0); return; }
    // The browser finds pictures in the document itself; others it is told about.
    if (!img.isConnected) {
      let list = pictureWaiting.get(src);
      if (!list) { list = []; pictureWaiting.set(src, list); H(OP.PICTURE, src); }
      if (list.length < 64 && !list.includes(img)) list.push(img);
    }
  }
  function picturesLanded(lines) {
    const landed = new Map();
    for (const line of lines) {
      const f = line.split('\t');
      if (!f[0]) continue;
      pictureState.set(f[0], [f[1] === '1', +f[2] || 0, +f[3] || 0]);
      landed.set(f[0], f[1] === '1');
    }
    if (!landed.size) return;
    const els = [];
    for (const img of document.querySelectorAll('img')) { const src = img.getAttribute('src'); if (landed.has(src)) els.push([img, src]); }
    for (const [src, list] of pictureWaiting) {
      if (!landed.has(src)) continue;
      pictureWaiting.delete(src);
      for (const img of list) if (!els.some(e => e[0] === img)) els.push([img, src]);
    }
    for (const [img, src] of els) {
      if (img.getAttribute('src') === src) img.dispatchEvent(new Event(landed.get(src) ? 'load' : 'error'));
    }
  }
  class HTMLImageElement extends HTMLElement {
    get src() { const h = this.getAttribute('src'); return h === null ? '' : resolveUrl(h); }
    set src(v) { this.setAttribute('src', v); }
    get currentSrc() { return this.src; }
    get complete() { const s = this.getAttribute('src'); return !s || pictureState.has(s); }
    get naturalWidth() { const st = pictureState.get(this.getAttribute('src')); return st && st[0] ? st[1] : 0; }
    get naturalHeight() { const st = pictureState.get(this.getAttribute('src')); return st && st[0] ? st[2] : 0; }
    decode() {
      return new Promise((resolve, reject) => {
        const s = this.getAttribute('src'), st = pictureState.get(s);
        if (st) { st[0] ? resolve() : reject(domError('The source image cannot be decoded.', 'EncodingError')); return; }
        const done = e => { this.removeEventListener('load', done); this.removeEventListener('error', done); e.type === 'load' ? resolve() : reject(domError('The source image cannot be decoded.', 'EncodingError')); };
        this.addEventListener('load', done); this.addEventListener('error', done);
      });
    }
  }
  reflect(HTMLImageElement, ['alt', 'width', 'height']);
  // ---- Forms ----
  const TEXT_TYPES = new Set(['text', 'search', 'email', 'url', 'tel', 'password', 'number']);
  function isText(el) {
    if (!el || el.nodeType !== 1) return false;
    if (el.localName === 'textarea') return true;
    return el.localName === 'input' && TEXT_TYPES.has((el.getAttribute('type') || 'text').toLowerCase());
  }
  function focusable(el) {
    for (let n = el; n && n.nodeType === 1; n = n.parentNode) {
      const t = n.localName;
      if (t === 'input' || t === 'textarea' || t === 'select' || t === 'button' || (t === 'a' && n.hasAttribute('href')) || n.hasAttribute('tabindex'))
        return n.hasAttribute('disabled') ? null : n;
    }
    return null;
  }
  // The text control being edited: its caret (in code points) and its value at focus.
  const edit = { el: null, caret: 0, start: '' };
  function showCaret() { if (edit.el && document._active === edit.el) H(OP.CARET, edit.el._id, String(edit.caret)); else H(OP.CARET); }
  function setFocus(el) {
    const prev = document._active;
    if (prev === el) return;
    if (prev && edit.el === prev && prev.value !== edit.start) prev.dispatchEvent(new Event('change', { bubbles: true }));
    document._active = el;
    edit.el = null;
    if (prev && prev.dispatchEvent) { prev.dispatchEvent(new FocusEvent('blur', { relatedTarget: el })); prev.dispatchEvent(new FocusEvent('focusout', { bubbles: true, relatedTarget: el })); }
    if (el && document._active === el) {
      el.dispatchEvent(new FocusEvent('focus', { relatedTarget: prev })); el.dispatchEvent(new FocusEvent('focusin', { bubbles: true, relatedTarget: prev }));
    }
    if (isText(document._active)) { edit.el = document._active; edit.start = edit.el.value; edit.caret = Array.from(edit.start).length; }
    showCaret();
  }
  function fire(el, type, Kind, init) { const ev = new (Kind || Event)(type, Object.assign({ bubbles: true }, init)); el.dispatchEvent(ev); return ev; }
  function formOf(el) {
    const id = el.getAttribute('form');
    if (id) { const f = document.getElementById(id); if (f && f.localName === 'form') return f; }
    return el.closest('form');
  }
  // Typing into the focused text control. Answers true when the key was used.
  function editKey(el, key, ctrl) {
    const chars = Array.from(el.value);
    let c = Math.min(edit.caret, chars.length), insert = null, removed = null, type = '';
    const multi = el.localName === 'textarea';
    const lineStart = i => { while (i > 0 && chars[i - 1] !== '\n') i--; return i; };
    const lineEnd = i => { while (i < chars.length && chars[i] !== '\n') i++; return i; };
    switch (key) {
      case 'ArrowLeft': c = Math.max(0, c - 1); break;
      case 'ArrowRight': c = Math.min(chars.length, c + 1); break;
      case 'Home': c = multi ? lineStart(c) : 0; break;
      case 'End': c = multi ? lineEnd(c) : chars.length; break;
      case 'ArrowUp': case 'ArrowDown': {
        if (!multi) { c = key === 'ArrowUp' ? 0 : chars.length; break; }
        const s0 = lineStart(c), col = c - s0;
        if (key === 'ArrowUp') { if (s0 === 0) { c = 0; break; } const p0 = lineStart(s0 - 1); c = Math.min(p0 + col, s0 - 1); }
        else { const e0 = lineEnd(c); if (e0 >= chars.length) { c = chars.length; break; } const n0 = e0 + 1; c = Math.min(n0 + col, lineEnd(n0)); }
        break;
      }
      case 'Backspace': if (c > 0) { removed = [c - 1, 1]; type = 'deleteContentBackward'; } break;
      case 'Delete': if (c < chars.length) { removed = [c, 1]; type = 'deleteContentForward'; } break;
      case 'Enter':
        if (multi) { insert = '\n'; type = 'insertLineBreak'; break; }
        // Enter commits the value (change), then submits the form.
        if (el.value !== edit.start) { edit.start = el.value; fire(el, 'change'); }
        { const f = formOf(el); if (f) submitForm(f, null, true); }
        return true;
      default:
        if (ctrl || Array.from(key).length !== 1) return false;
        insert = key; type = 'insertText';
    }
    if (insert !== null || removed) {
      const max = el.hasAttribute('maxlength') ? +el.getAttribute('maxlength') : -1;
      if (insert !== null && max >= 0 && chars.length >= max) { edit.caret = c; showCaret(); return true; }
      if (el.hasAttribute('readonly')) return true;
      if (!fire(el, 'beforeinput', InputEvent, { cancelable: true, data: insert, inputType: type }).defaultPrevented) {
        if (removed) { chars.splice(removed[0], removed[1]); c = removed[0]; }
        if (insert !== null) { chars.splice(c, 0, insert); c += 1; }
        H(OP.VALUE, el._id, chars.join(''));
        edit.caret = c;
        fire(el, 'input', InputEvent, { data: insert, inputType: type });
      }
    }
    edit.caret = c;
    showCaret();
    return true;
  }
  // What a successful submission of `form` sends: [name, value] pairs.
  function formEntries(form, submitter) {
    const out = [];
    for (const el of form.elements) {
      const name = el.getAttribute('name');
      if (!name || disabledControl(el)) continue;
      const t = el.localName === 'input' ? el.type : el.localName;
      if ((t === 'checkbox' || t === 'radio') && !el.checked) continue;
      if (t === 'submit' || t === 'image' || t === 'reset' || t === 'button' || (el.localName === 'button' && el !== submitter)) { if (el !== submitter) continue; }
      if (t === 'file') continue;
      if ((t === 'checkbox' || t === 'radio') && !el.hasAttribute('value')) { out.push([name, 'on']); continue; }
      out.push([name, el.value]);
    }
    return out;
  }
  function submitForm(form, submitter, events) {
    if (events) {
      if (!form.checkValidity()) return;
      const ev = new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter });
      form.dispatchEvent(ev);
      if (ev.defaultPrevented) return;
    }
    const attr = (n, f) => (submitter && submitter.getAttribute(f)) || form.getAttribute(n);
    const method = (attr('method', 'formmethod') || 'get').toLowerCase();
    if (method === 'dialog') return;
    const action = resolveUrl(attr('action', 'formaction') || H(OP.LOCATION) || '');
    const enc = v => encodeURIComponent(String(v).replace(/\r?\n|\r/g, '\r\n')).replace(/[!'()~]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase()).replace(/%20/g, '+');
    const entries = formEntries(form, submitter);
    const query = entries.map(([k, v]) => enc(k) + '=' + enc(v)).join('&');
    if (method === 'post') {
      const enctype = (attr('enctype', 'formenctype') || '').toLowerCase().trim();
      const crlf = v => String(v).replace(/\r?\n|\r/g, '\r\n');
      if (enctype === 'multipart/form-data') {
        const b = '----SexOSFormBoundary' + Math.random().toString(36).slice(2, 14);
        const name = n => crlf(n).replace(/\r/g, '%0D').replace(/\n/g, '%0A').replace(/"/g, '%22');
        const body = entries.map(([k, v]) => '--' + b + '\r\nContent-Disposition: form-data; name="' + name(k) + '"\r\n\r\n' + crlf(v) + '\r\n').join('') + '--' + b + '--\r\n';
        H(OP.NAVIGATE, action, 'POST', body, 'multipart/form-data; boundary=' + b);
      } else if (enctype === 'text/plain') {
        H(OP.NAVIGATE, action, 'POST', entries.map(([k, v]) => k + '=' + v + '\r\n').join(''), 'text/plain');
      } else H(OP.NAVIGATE, action, 'POST', query);
      return;
    }
    H(OP.NAVIGATE, action.replace(/[?#].*$/, '') + '?' + query);
  }
  // A click on `el`: checkboxes and radios change before the click and change back if
  // it is cancelled; submit and reset buttons, selects and labels act after it.
  function activate(target, ev) {
    // A click inside a button (on its text, say) activates the button; the event still
    // goes to what was clicked.
    const inner = target.localName;
    const el = (inner !== 'input' && inner !== 'button' && inner !== 'select' && inner !== 'textarea' && target.closest('button')) || target;
    const t = el.localName, type = t === 'input' ? el.type : '';
    if (el.hasAttribute('disabled') && (t === 'input' || t === 'button' || t === 'select' || t === 'textarea')) return true;
    let undo = null, changed = true;
    if (type === 'checkbox') { const was = el.checked; el.checked = !was; undo = () => { el.checked = was; }; }
    else if (type === 'radio' && !el.checked) {
      const group = el.name ? radios(el) : [];
      const was = group.find(r => r.checked);
      for (const r of group) r.checked = false;
      el.checked = true;
      undo = () => { el.checked = false; if (was) was.checked = true; };
    } else if (type === 'radio') { undo = () => {}; changed = false; }
    const ok = target._dispatch(ev);
    if (undo) {
      if (!ok) { undo(); return ok; }
      if (changed) { fire(el, 'input', InputEvent); fire(el, 'change'); }
      return ok;
    }
    if (!ok) return ok;
    const button = t === 'button' ? (el.getAttribute('type') || 'submit').toLowerCase() : type;
    if (button === 'submit' || button === 'image') { const f = formOf(el); if (f) submitForm(f, el, true); }
    else if (button === 'reset') { const f = formOf(el); if (f) f.reset(); }
    else if (t === 'select') {
      const opts = el.options;
      if (opts.length) { el.selectedIndex = (el.selectedIndex + 1) % opts.length; fire(el, 'input', InputEvent); fire(el, 'change'); }
    } else if (t !== 'input' && t !== 'textarea' && t !== 'a') {
      const label = el.closest('label');
      if (label) {
        const control = label.control;
        if (control && control !== el && !control.contains(el)) { if (isText(control) || control.localName === 'select') control.focus(); else control.click(); }
      }
    }
    return ok;
  }
  function disabledControl(el) { for (let n = el; n && n.nodeType === 1; n = n.parentNode) if (n.hasAttribute('disabled') && (n === el || n.localName === 'fieldset')) return true; return false; }
  function radios(el) { return (formOf(el) || document).querySelectorAll('input').filter(r => r.type === 'radio' && r.name === el.name && formOf(r) === formOf(el)); }
  function controlValidity(el) {
    if (el.hasAttribute('disabled') || !el.hasAttribute('required')) return true;
    const t = el.localName === 'input' ? el.type : el.localName;
    if (t === 'checkbox') return el.checked;
    if (t === 'radio') return radios(el).some(r => r.checked);
    return el.value !== '';
  }
  class HTMLInputElement extends HTMLElement {
    get value() { return H(OP.VALUE, this._id) || ''; }
    set value(v) { v = v === null || v === undefined ? '' : String(v); H(OP.VALUE, this._id, v); if (edit.el === this) { edit.caret = Array.from(v).length; showCaret(); } }
    get defaultValue() { return this.getAttribute('value') || ''; }
    set defaultValue(v) { this.setAttribute('value', v); }
    get valueAsNumber() { const n = parseFloat(this.value); return isNaN(n) ? NaN : n; }
    set valueAsNumber(n) { this.value = String(n); }
    get form() { return formOf(this); }
    // The page shows (and CSS matches) the live state through the checked attribute, so
    // the default is kept here once the state first changes.
    get defaultChecked() { return defaultChecked.has(this) ? defaultChecked.get(this) : this.hasAttribute('checked'); }
    set defaultChecked(v) { if (defaultChecked.has(this)) defaultChecked.set(this, !!v); else this.toggleAttribute('checked', !!v); }
    get selectionStart() { return edit.el === this ? edit.caret : this.value.length; }
    get selectionEnd() { return this.selectionStart; }
    set selectionStart(v) { if (edit.el === this) edit.caret = Math.max(0, Math.min(this.value.length, v | 0)); }
    set selectionEnd(v) {}
    setSelectionRange(a) { this.selectionStart = a; }
    setSelectionRange(a) { if (edit.el === this) { edit.caret = Math.max(0, Math.min(+a || 0, Array.from(this.value).length)); showCaret(); } }
    select() {}
    get validity() { const valid = controlValidity(this); return { valid, valueMissing: !valid }; }
    checkValidity() { return controlValidity(this); }
    reportValidity() { return controlValidity(this); }
    setCustomValidity() {}
    get labels() { return this.id ? document.querySelectorAll('label').filter(l => l.control === this) : []; }
    get checked() { return this.hasAttribute('checked'); }
    set checked(v) { if (!defaultChecked.has(this)) defaultChecked.set(this, this.hasAttribute('checked')); this.toggleAttribute('checked', !!v); }
    get disabled() { return this.hasAttribute('disabled'); }
    set disabled(v) { this.toggleAttribute('disabled', !!v); }
    get type() { return (this.getAttribute('type') || 'text').toLowerCase(); }
    set type(v) { this.setAttribute('type', v); }
  }
  reflect(HTMLInputElement, ['name', 'placeholder', 'min', 'max', 'step', 'pattern', 'autocomplete']);
  for (const p of ['required', 'readOnly', 'multiple', 'autofocus']) Object.defineProperty(HTMLInputElement.prototype, p, { get() { return this.hasAttribute(p.toLowerCase()); }, set(v) { this.toggleAttribute(p.toLowerCase(), !!v); }, configurable: true });
  Object.defineProperty(HTMLInputElement.prototype, 'maxLength', { get() { return this.hasAttribute('maxlength') ? +this.getAttribute('maxlength') : -1; }, set(v) { this.setAttribute('maxlength', v); }, configurable: true });
  class HTMLTextAreaElement extends HTMLInputElement {
    get type() { return 'textarea'; }
    get defaultValue() { return this.textContent; }
    set defaultValue(v) { this.textContent = v; }
    get rows() { return +(this.getAttribute('rows') || 2); }
    set rows(v) { this.setAttribute('rows', String(v)); }
    get cols() { return +(this.getAttribute('cols') || 20); }
    set cols(v) { this.setAttribute('cols', String(v)); }
  }
  class HTMLOptionElement extends HTMLElement {
    get value() { const v = this.getAttribute('value'); return v === null ? this.text : v; }
    set value(v) { this.setAttribute('value', v); }
    get text() { return this.textContent.replace(/\s+/g, ' ').trim(); }
    set text(v) { this.textContent = v; }
    get label() { return this.getAttribute('label') || this.text; }
    set label(v) { this.setAttribute('label', v); }
    get selected() { const s = this.closest('select'); return s ? s.selectedIndex === s.options.indexOf(this) : this.hasAttribute('selected'); }
    set selected(v) { const s = this.closest('select'); if (s && v) s.selectedIndex = s.options.indexOf(this); else this.toggleAttribute('selected', !!v); }
    get defaultSelected() { return this.hasAttribute('selected'); }
    set defaultSelected(v) { this.toggleAttribute('selected', !!v); }
    get index() { const s = this.closest('select'); return s ? s.options.indexOf(this) : 0; }
    get disabled() { return this.hasAttribute('disabled'); }
    set disabled(v) { this.toggleAttribute('disabled', !!v); }
    get form() { const s = this.closest('select'); return s ? s.form : null; }
  }
  class HTMLSelectElement extends HTMLElement {
    get options() { const o = this.querySelectorAll('option'); o.item = i => o[i] || null; o.namedItem = n => o.find(x => x.id === n) || null; return o; }
    get length() { return this.options.length; }
    get selectedIndex() { const o = this.options; const i = o.findIndex(x => x.hasAttribute('selected')); return i >= 0 ? i : o.length ? 0 : -1; }
    set selectedIndex(i) { const o = this.options; o.forEach((x, k) => x.toggleAttribute('selected', k === +i)); }
    get selectedOptions() { const i = this.selectedIndex; return i >= 0 ? [this.options[i]] : []; }
    get value() { const i = this.selectedIndex; return i >= 0 ? this.options[i].value : ''; }
    set value(v) { this.selectedIndex = this.options.findIndex(x => x.value === String(v)); }
    get type() { return this.hasAttribute('multiple') ? 'select-multiple' : 'select-one'; }
    get form() { return formOf(this); }
    get disabled() { return this.hasAttribute('disabled'); }
    set disabled(v) { this.toggleAttribute('disabled', !!v); }
    item(i) { return this.options[i] || null; }
    add(opt, before) { this.insertBefore(opt, typeof before === 'number' ? this.options[before] || null : before || null); }
    checkValidity() { return !this.hasAttribute('required') || this.value !== ''; }
    reportValidity() { return this.checkValidity(); }
    setCustomValidity() {}
    get validity() { const valid = this.checkValidity(); return { valid, valueMissing: !valid }; }
  }
  reflect(HTMLSelectElement, ['name']);
  class HTMLFormElement extends HTMLElement {
    get elements() {
      const out = document.querySelectorAll('input, select, textarea, button').filter(el => formOf(el) === this);
      for (const el of out) { const n = el.getAttribute('name') || el.id; if (n && isNaN(n) && !(n in out)) out[n] = el; }
      out.namedItem = n => out.find(el => el.getAttribute('name') === n || el.id === n) || null;
      return out;
    }
    get length() { return this.elements.length; }
    get action() { return resolveUrl(this.getAttribute('action') || H(OP.LOCATION) || ''); }
    set action(v) { this.setAttribute('action', v); }
    get method() { const m = (this.getAttribute('method') || 'get').toLowerCase(); return m === 'post' || m === 'dialog' ? m : 'get'; }
    set method(v) { this.setAttribute('method', v); }
    submit() { submitForm(this, null, false); }
    requestSubmit(submitter) { submitForm(this, submitter || null, true); }
    reset() {
      if (fire(this, 'reset', Event, { cancelable: true }).defaultPrevented) return;
      for (const el of this.elements) {
        if (el.localName === 'select') { const o = el.options; const i = o.findIndex(x => x.defaultSelected); el.selectedIndex = i; }
        else if (el.localName === 'input' && (el.type === 'checkbox' || el.type === 'radio')) el.checked = el.defaultChecked;
        else if (el.localName === 'textarea' || el.localName === 'input') el.value = el.defaultValue;
      }
    }
    checkValidity() { return this.elements.every(el => !el.checkValidity || el.checkValidity()); }
    reportValidity() { return this.checkValidity(); }
  }
  reflect(HTMLFormElement, ['name', 'target', 'enctype']);
  class HTMLLabelElement extends HTMLElement {
    get htmlFor() { return this.getAttribute('for') || ''; }
    set htmlFor(v) { this.setAttribute('for', v); }
    get control() {
      const f = this.getAttribute('for');
      if (f) { const c = document.getElementById(f); return c && /^(input|select|textarea|button)$/.test(c.localName) ? c : null; }
      return this.querySelector('input, select, textarea, button');
    }
    get form() { const c = this.control; return c ? c.form : null; }
  }
  class FormData {
    constructor(form, submitter) { this._l = form ? formEntries(form, submitter || null) : []; }
    append(k, v) { this._l.push([String(k), String(v)]); }
    set(k, v) { this.delete(k); this.append(k, v); }
    delete(k) { this._l = this._l.filter(p => p[0] !== String(k)); }
    get(k) { const p = this._l.find(p => p[0] === String(k)); return p ? p[1] : null; }
    getAll(k) { return this._l.filter(p => p[0] === String(k)).map(p => p[1]); }
    has(k) { return this._l.some(p => p[0] === String(k)); }
    entries() { return this._l.map(p => p.slice())[Symbol.iterator](); }
    keys() { return this._l.map(p => p[0])[Symbol.iterator](); }
    values() { return this._l.map(p => p[1])[Symbol.iterator](); }
    forEach(fn, self) { for (const [k, v] of this._l) fn.call(self, v, k, this); }
    [Symbol.iterator]() { return this.entries(); }
  }
  class HTMLButtonElement extends HTMLElement {
    get form() { return formOf(this); }
    checkValidity() { return true; }
    get disabled() { return this.hasAttribute('disabled'); }
    set disabled(v) { this.toggleAttribute('disabled', !!v); }
    get type() { return (this.getAttribute('type') || 'submit').toLowerCase(); }
    set type(v) { this.setAttribute('type', v); }
  }
  reflect(HTMLButtonElement, ['name', 'value']);
  class HTMLTemplateElement extends HTMLElement {
    // One fragment per template, kept: pages change it and stamp it later. A new
    // fragment parsed on every read made Polymer (YouTube) prepare one copy and stamp
    // another, so its node indexes missed and the app died with a blank page. The
    // parser puts a template's children under the element; the first read moves them
    // into the fragment, so selectors and custom element upgrades skip them, as the
    // spec has it.
    get content() {
      let f = this._sxContent;
      if (!f) {
        f = document.createDocumentFragment();
        defineOwn(this, '_sxContent', { value: f, configurable: true });
        while (this.firstChild) f.appendChild(this.firstChild);
      }
      return f;
    }
    get innerHTML() { return this.content.innerHTML; }
    set innerHTML(v) { this.content.innerHTML = v; }
    cloneNode(deep) {
      const copy = super.cloneNode(false);
      if (deep) copy.content.appendChild(this.content.cloneNode(true));
      return copy;
    }
  }
  const bitmapSources = new WeakMap();
  class ImageBitmap {
    constructor() { throw new TypeError('Illegal constructor'); }
    get width() { return bitmapSources.get(this)?.width || 0; }
    get height() { return bitmapSources.get(this)?.height || 0; }
    close() {
      const state = bitmapSources.get(this);
      if (state?.canvas) { flushCanvases(); state.canvas.width = state.canvas.height = 0; }
      bitmapSources.set(this, null);
    }
  }
  function bitmapCanvas(bitmap) {
    const state = bitmapSources.get(bitmap);
    if (!state) throw domError('The ImageBitmap was closed', 'InvalidStateError');
    if (!state.canvas) {
      const c = document.createElement('canvas');
      c.width = state.width;
      c.height = state.height;
      c.getContext('2d').putImageData(state, 0, 0);
      state.canvas = c;
      state.data = null;
    }
    return state.canvas;
  }
  async function createImageBitmap(source, ...args) {
    if (!(source instanceof Blob)) return source;
    const raw = H(OP.BITMAP_DECODE | 0x10000, wholeBuffer(source._b));
    if (!raw) throw domError('Could not decode image', 'InvalidStateError');
    const dims = new DataView(raw);
    const width = dims.getUint32(0, true), height = dims.getUint32(4, true);
    const bitmap = Object.create(ImageBitmap.prototype);
    bitmapSources.set(bitmap, {width, height, data: new Uint8ClampedArray(raw, 8), canvas: null});
    const cropped = args.length >= 4;
    const options = (cropped ? args[4] : args[0]) || {};
    if (!cropped && options.resizeWidth == null && options.resizeHeight == null && options.imageOrientation !== 'flipY') return bitmap;
    let [x,y,w,h] = cropped ? args.slice(0,4).map(v => v | 0) : [0,0,width,height];
    if (!w || !h) throw new RangeError('Empty source rectangle');
    if (w < 0) { x += w; w = -w; }
    if (h < 0) { y += h; h = -h; }
    const rw = options.resizeWidth ?? Math.ceil(w * (options.resizeHeight ?? h) / h);
    const rh = options.resizeHeight ?? Math.ceil(h * rw / w);
    if (!(rw >= 1 && rh >= 1 && rw <= 4096 && rh <= 4096 && rw*rh <= 8388608)) throw new RangeError('Invalid bitmap size');
    const c = document.createElement('canvas'); c.width = rw; c.height = rh;
    const ctx = c.getContext('2d');
    if (options.imageOrientation === 'flipY') { ctx.translate(0,c.height); ctx.scale(1,-1); }
    ctx.drawImage(bitmap, x,y,w,h, 0,0,c.width,c.height);
    ctx._flush();
    bitmap.close();
    bitmapSources.set(bitmap, {width:c.width, height:c.height, canvas:c});
    return bitmap;
  }
  class HTMLCanvasElement extends HTMLElement {
    get width() { return +(this.getAttribute('width') || 300); }
    set width(v) { this.setAttribute('width', Math.max(0, Math.floor(+v) || 0)); this._resized(); }
    get height() { return +(this.getAttribute('height') || 150); }
    set height(v) { this.setAttribute('height', Math.max(0, Math.floor(+v) || 0)); this._resized(); }
    // Setting either size, even to the same value, clears the bitmap and the context's state.
    _resized() {
      if (this._ctx) this._ctx._resize(this.width, this.height);
      if (this._gl) this._gl._resize(this.width, this.height);
      if (this._gpu) this._gpu._resize(this.width, this.height);
    }
    getContext(kind, attrs) {
      kind = String(kind).toLowerCase();
      if (kind === '2d') return this._gl || this._gpu ? null : this._ctx || (this._ctx = new CanvasRenderingContext2D(this));
      if (kind === 'webgpu') return this._ctx || this._gl ? null : this._gpu || (this._gpu = new GPUCanvasContext(this));
      if (kind !== 'webgl' && kind !== 'experimental-webgl' && kind !== 'webgl2') return null;
      if (this._ctx || this._gpu) return null;
      const v2 = kind === 'webgl2';
      if (this._gl) return this._gl._v2 === v2 || !v2 ? this._gl : null;
      return (this._gl = v2 ? new WebGL2RenderingContext(this, attrs) : new WebGLRenderingContext(this, attrs));
    }
    toDataURL() { return 'data:,'; }
    // A stream of what the canvas draws, at most `fps` pictures a second (default 30).
    captureStream(fps) {
      const rate = fps === undefined ? 30 : Math.min(60, Math.max(0, +fps || 0));
      return new MediaStream([new CanvasCaptureMediaStreamTrack(this, rate)]);
    }
  }

  // ---- Canvas 2D ----
  // Calls are queued as commands (fields split by \x1f, commands by \x1e) and sent in
  // batches; the browser draws them with tiny-skia and Geist. State lives on both sides:
  // here for reading back, there for drawing.
  const FS = '\x1f';
  const dirtyContexts = new Set();
  function flushCanvases() {
    for (const c of dirtyContexts) c._flush();
    dirtyContexts.clear();
  }
  // Whole numbers skip the float rounding and printing, which are slow without a float unit.
  const num = v => { v = +v; return (v | 0) === v ? '' + v : Number.isFinite(v) ? String(Math.round(v * 1000) / 1000) : null; };
  class CanvasGradient {
    constructor(kind, args) { this._kind = kind; this._args = args; this._stops = []; this._v = 0; }
    addColorStop(offset, color) { this._stops.push([+offset, String(color)]); this._v++; }
    _encode() { return [this._kind, ...this._args.map(num), this._stops.length, ...this._stops.flat().map(String)]; }
  }
  class CanvasPattern {}
  class CanvasRenderingContext2D {
    constructor(canvas) {
      this.canvas = canvas;
      this._q = [];
      this._s = { fillStyle: '#000000', strokeStyle: '#000000', lineWidth: 1, globalAlpha: 1, lineCap: 'butt', lineJoin: 'miter',
        font: '10px sans-serif', textAlign: 'start', textBaseline: 'alphabetic', globalCompositeOperation: 'source-over',
        miterLimit: 10, shadowBlur: 0, shadowColor: 'rgba(0, 0, 0, 0)', shadowOffsetX: 0, shadowOffsetY: 0, imageSmoothingEnabled: true,
        lineDashOffset: 0 };
      this._stack = [];
      this._dash = [];
    }
    _c(...a) {
      for (let i = 1; i < a.length; i++) if (a[i] === null) return; // NaN or Infinity: the call is ignored
      this._q.push(a.join(FS));
      dirtyContexts.add(this);
      if (this._q.length >= 2048) this._flush();
    }
    _flush() { if (this._q.length) { H(OP.CANVAS, this.canvas._id, this._q.join('\x1e')); this._q = []; } }
    _style(which, v) {
      if (v instanceof CanvasGradient) { this._s[which] = v; this._s[which + 'V'] = v._v; this._c(which === 'fillStyle' ? 'fs' : 'ss', ...v._encode()); return; }
      if (typeof v !== 'string') return;
      this._s[which] = v;
      this._c(which === 'fillStyle' ? 'fs' : 'ss', 'c', v);
    }
    // A gradient can gain stops after it is assigned: send it again before drawing with it.
    _sync(which) {
      const g = this._s[which];
      if (g instanceof CanvasGradient && this._s[which + 'V'] !== g._v) this._style(which, g);
    }
    _resize(w, h) {
      this._s = new CanvasRenderingContext2D(this.canvas)._s; this._stack = []; this._dash = [];
      this._c('sz', w, h);
    }
    get fillStyle() { return this._s.fillStyle; }
    set fillStyle(v) { this._style('fillStyle', v); }
    get strokeStyle() { return this._s.strokeStyle; }
    set strokeStyle(v) { this._style('strokeStyle', v); }
    get lineWidth() { return this._s.lineWidth; }
    set lineWidth(v) { v = +v; if (v > 0 && Number.isFinite(v)) { this._s.lineWidth = v; this._c('lw', num(v)); } }
    get globalAlpha() { return this._s.globalAlpha; }
    set globalAlpha(v) { v = +v; if (v >= 0 && v <= 1) { this._s.globalAlpha = v; this._c('ga', num(v)); } }
    get lineCap() { return this._s.lineCap; }
    set lineCap(v) { if (['butt', 'round', 'square'].includes(v)) { this._s.lineCap = v; this._c('lc', v); } }
    get lineJoin() { return this._s.lineJoin; }
    set lineJoin(v) { if (['miter', 'round', 'bevel'].includes(v)) { this._s.lineJoin = v; this._c('lj', v); } }
    get font() { return this._s.font; }
    set font(v) { this._s.font = String(v); this._c('fo', this._s.font); }
    get textAlign() { return this._s.textAlign; }
    set textAlign(v) { if (['start', 'end', 'left', 'right', 'center'].includes(v)) { this._s.textAlign = v; this._c('ta', v); } }
    get textBaseline() { return this._s.textBaseline; }
    set textBaseline(v) { if (['top', 'hanging', 'middle', 'alphabetic', 'ideographic', 'bottom'].includes(v)) { this._s.textBaseline = v; this._c('tb', v); } }
    get globalCompositeOperation() { return this._s.globalCompositeOperation; }
    set globalCompositeOperation(v) { this._s.globalCompositeOperation = String(v); this._c('co', this._s.globalCompositeOperation); }
    save() { this._stack.push(Object.assign({}, this._s)); this._c('sv'); }
    restore() { const s = this._stack.pop(); if (s) { this._s = s; this._c('rs'); } }
    reset() { this._s = new CanvasRenderingContext2D(this.canvas)._s; this._stack = []; this._c('re0'); }
    setTransform(a, b, c, d, e, f) {
      if (typeof a === 'object' && a !== null) ({ a, b, c, d, e, f } = a);
      if (a === undefined) [a, b, c, d, e, f] = [1, 0, 0, 1, 0, 0];
      this._c('st', num(a), num(b), num(c), num(d), num(e), num(f));
    }
    resetTransform() { this.setTransform(1, 0, 0, 1, 0, 0); }
    transform(a, b, c, d, e, f) { this._c('tf', num(a), num(b), num(c), num(d), num(e), num(f)); }
    translate(x, y) { this._c('tf', 1, 0, 0, 1, num(x), num(y)); }
    scale(x, y) { this._c('tf', num(x), 0, 0, num(y), 0, 0); }
    rotate(a) { const c = Math.cos(a), s = Math.sin(a); this._c('tf', num(c), num(s), num(-s), num(c), 0, 0); }
    beginPath() { this._c('bp'); }
    closePath() { this._c('cp'); }
    moveTo(x, y) { this._c('mt', num(x), num(y)); }
    lineTo(x, y) { this._c('lt', num(x), num(y)); }
    quadraticCurveTo(cx, cy, x, y) { this._c('qc', num(cx), num(cy), num(x), num(y)); }
    bezierCurveTo(a, b, c, d, x, y) { this._c('bc', num(a), num(b), num(c), num(d), num(x), num(y)); }
    arc(x, y, r, a0, a1, ccw) { if (r < 0) throw domError('Negative radius'); this._c('el', num(x), num(y), num(r), num(r), 0, num(a0), num(a1), ccw ? 1 : 0); }
    ellipse(x, y, rx, ry, rot, a0, a1, ccw) { if (rx < 0 || ry < 0) throw domError('Negative radius'); this._c('el', num(x), num(y), num(rx), num(ry), num(rot), num(a0), num(a1), ccw ? 1 : 0); }
    arcTo(x1, y1, x2, y2, r) { this._c('at', num(x1), num(y1), num(x2), num(y2), num(r)); }
    rect(x, y, w, h) { this._c('rc', num(x), num(y), num(w), num(h)); }
    roundRect(x, y, w, h, r) { const v = Array.isArray(r) ? r[0] : r; this._c('rr', num(x), num(y), num(w), num(h), num(v || 0)); }
    fill(a, b) { this._sync('fillStyle'); const rule = typeof a === 'string' ? a : b; this._c('fi', rule === 'evenodd' ? 'evenodd' : 'nonzero'); }
    stroke() { this._sync('strokeStyle'); this._c('sk'); }
    clip() { /* not yet: drawing is not clipped */ }
    fillRect(x, y, w, h) { this._sync('fillStyle'); this._c('fr', num(x), num(y), num(w), num(h)); }
    strokeRect(x, y, w, h) { this._sync('strokeStyle'); this._c('sr', num(x), num(y), num(w), num(h)); }
    clearRect(x, y, w, h) { this._c('cr', num(x), num(y), num(w), num(h)); }
    fillText(t, x, y) { this._sync('fillStyle'); this._c('ft', String(t).replace(/[\x1e\x1f]/g, ' '), num(x), num(y)); }
    strokeText(t, x, y) { this.fillText(t, x, y); }
    measureText(t) {
      const width = +H(OP.MEASURE, this._s.font, String(t));
      const size = (/(\d+(?:\.\d+)?)px/.exec(this._s.font) || [0, 10])[1] * 1;
      return { width, actualBoundingBoxLeft: 0, actualBoundingBoxRight: width, actualBoundingBoxAscent: size * 0.75,
        actualBoundingBoxDescent: size * 0.25, fontBoundingBoxAscent: size * 0.9, fontBoundingBoxDescent: size * 0.25 };
    }
    createLinearGradient(x0, y0, x1, y1) { return new CanvasGradient('l', [x0, y0, x1, y1]); }
    createRadialGradient(x0, y0, r0, x1, y1, r1) { return new CanvasGradient('r', [x0, y0, r0, x1, y1, r1]); }
    createPattern() { return null; }
    setLineDash(d) { this._dash = Array.isArray(d) ? d.slice() : []; }
    getLineDash() { return this._dash.slice(); }
    isPointInPath() { return false; }
    // Draws a picture (an <img> or another canvas) as drawImage(src, dx, dy[, dw, dh]) or
    // drawImage(src, sx, sy, sw, sh, dx, dy, dw, dh). A canvas source shows what it has drawn so far.
    drawImage(src, ...a) {
      let name, w, h;
      if (bitmapSources.has(src)) src = bitmapCanvas(src);
      if (src && src.tagName === 'CANVAS') {
        // The copy must see the source as it is now: what this canvas queued before goes
        // first, then the source's own drawing, then the copy.
        if (src._ctx && src._ctx._q.length) { this._flush(); src._ctx._flush(); }
        name = 'canvas:' + src._id; w = src.width; h = src.height;
      } else if (src && src.tagName === 'IMG') {
        name = src.getAttribute('src') || ''; w = src.naturalWidth || 0; h = src.naturalHeight || 0;
      } else if (src && src.tagName === 'VIDEO') {
        // The picture the video shows now (a file, a stream or the camera).
        name = 'video:' + src._id; w = src.videoWidth; h = src.videoHeight;
        if (!(w > 0 && h > 0)) return;
      } else return;
      let sx = 0, sy = 0, sw = w, sh = h, dx, dy, dw, dh;
      if (a.length >= 8) [sx, sy, sw, sh, dx, dy, dw, dh] = a;
      else if (a.length >= 4) { [dx, dy, dw, dh] = a; sw = w; sh = h; }
      else { [dx, dy] = a; dw = w; dh = h; }
      if (a.length < 8 && !(w > 0 && h > 0)) { sw = sh = -1; }
      this._c('di', name.replace(/[\x1e\x1f]/g, ' '), num(sx), num(sy), num(sw), num(sh), num(dx), num(dy), num(dw === undefined ? sw : dw), num(dh === undefined ? sh : dh));
    }
    getImageData(x, y, w, h) {
      x |= 0; y |= 0; w |= 0; h |= 0;
      if (!w || !h) throw new DOMException('Empty image', 'IndexSizeError');
      if (w < 0) { x += w; w = -w; }
      if (h < 0) { y += h; h = -h; }
      if (w * h > 8388608) throw new RangeError('ImageData exceeds canvas size limit');
      this._flush();
      const b = H(OP.CANVAS_PIXELS | 0x10000, this.canvas._id, 'get', x, y, w, h);
      if (b && !b.byteLength) throw new DOMException('Canvas pixels are not origin-clean', 'SecurityError');
      return { width: w, height: h, data: new Uint8ClampedArray(b || w * h * 4) };
    }
    createImageData(w, h) { return { width: w, height: h, data: new Uint8ClampedArray(Math.max(0, w * h * 4)) }; }
    putImageData(img, dx, dy, sx = 0, sy = 0, sw = img.width, sh = img.height) {
      const {width: w, height: h, data} = img;
      if (!(data instanceof Uint8ClampedArray) || data.length !== w*h*4) throw new TypeError('Invalid ImageData');
      dx |= 0; dy |= 0; sx |= 0; sy |= 0; sw |= 0; sh |= 0;
      if (sw < 0) { sx += sw; sw = -sw; }
      if (sh < 0) { sy += sh; sh = -sh; }
      const x = Math.max(0, sx, -dx), y = Math.max(0, sy, -dy);
      const width = Math.min(w, sx + sw, this.canvas.width - dx) - x;
      const height = Math.min(h, sy + sh, this.canvas.height - dy) - y;
      if (width <= 0 || height <= 0) return;
      this._flush();
      // Send just the touched span. A full procedural texture uses its buffer directly.
      const start = data.byteOffset + 4*(y*w+x), end = start + 4*((height-1)*w+width);
      const bytes = start === 0 && end === data.buffer.byteLength ? data.buffer : data.buffer.slice(start, end);
      H(OP.CANVAS_PIXELS, this.canvas._id, 'put', dx+x, dy+y, width, height, w, bytes);
    }
  }
  // Video and sound. The browser decodes and plays them (sex-media); scripts send it
  // requests and it answers with 'media' dispatches carrying each element's state.
  const MEDIA_TYPES = /^(video|audio)\/(mp4|webm|ogg|mpeg|mp3|aac|flac|wav|x-wav|x-m4a|quicktime|x-matroska)\b/i;
  class HTMLMediaElement extends HTMLElement {
    _s() {
      return this._st || (this._st = { t: 0, d: NaN, paused: true, ended: false, w: 0, h: 0, ready: 0, frames: 0,
        volume: 1, muted: this.hasAttribute('muted'), seeking: false, error: null });
    }
    _ask(verb, arg) { H(OP.MEDIA, this._id, verb, arg === undefined ? '' : String(arg)); }
    play() {
      const s = this._s();
      if (s.paused) { s.paused = false; this._ask('play'); }
      return Promise.resolve();
    }
    pause() { const s = this._s(); if (!s.paused) { s.paused = true; this._ask('pause'); } }
    load() {
      const s = this._s(); s.t = 0; s.ended = false; s.ready = 0; s.frames = 0;
      if (this._ms) { this._ms._detach(); this._ms = null; }
      // A MediaSource's object URL or srcObject: the page feeds the bytes (Media Source Extensions).
      if (this._srcObject instanceof MediaSource) { this._ms = this._srcObject; this._ms._attach(this); return; }
      // A camera or microphone stream: the browser shows the camera's pictures itself.
      if (this._srcObject instanceof MediaStream) { liveElements.add(this); this._live(); return; }
      liveElements.delete(this);
      const ms = blobUrls.get(this.getAttribute('src') || '');
      if (ms instanceof MediaSource) { this._ms = ms; ms._attach(this); return; }
      // A Blob (a MediaRecorder's recording, a file the page made): its bytes play as a file.
      if (ms instanceof Blob) { this._ask('blob'); H(OP.MEDIA_APPEND, this._id, 'file', ms._b.slice().buffer); return; }
      this._ask('load');
    }
    canPlayType(type) {
      const s = String(type);
      if (MSE_TYPE.test(s)) {
        if (!mseSupported(s)) return '';
        return /codecs\s*=/i.test(s) ? 'probably' : 'maybe';
      }
      return MEDIA_TYPES.test(s) ? 'maybe' : '';
    }
    // What a stream element shows now: 'video' while its stream has a live, enabled
    // camera track, 'screen' for a shared screen or window, 'canvas:N' for a canvas's
    // captureStream, else nothing (a microphone alone is not played back: it would echo).
    _live() {
      const st = this._srcObject;
      const live = t => t.readyState === 'live' && t.enabled;
      const v = st instanceof MediaStream && st.getVideoTracks().find(live);
      // The far side's sound plays; a local microphone is not played back.
      const a = st instanceof MediaStream && st.getAudioTracks().find(t => live(t) && t._src.startsWith('rtc:'));
      const vk = !v ? '' : v._src === 'camera' ? 'video' : v._src === 'screen' ? 'screen' : v._src.startsWith('canvas:') || v._src.startsWith('rtc:') ? v._src : '';
      const key = vk || a ? (vk || '-') + (a ? ' ' + a._src : '') : '';
      if (this._liveKey === key) return;
      this._liveKey = key;
      this._ask('live', key);
    }
    get srcObject() { return this._srcObject || null; }
    set srcObject(v) { this._srcObject = v === undefined ? null : v; this._liveKey = undefined; this.load(); }
    get src() { const h = this.getAttribute('src'); return h === null ? '' : resolveUrl(h); }
    set src(v) { this.setAttribute('src', v); this.load(); }
    get currentSrc() { return this.src; }
    get currentTime() { return this._s().t; }
    set currentTime(v) { const s = this._s(); s.t = Math.max(0, +v || 0); s.seeking = true; s.seekTo = s.t; this._ask('seek', s.t); }
    get duration() { return this._ms ? this._ms._d : this._s().d; }
    get paused() { return this._s().paused; }
    get ended() { return this._s().ended; }
    get seeking() { return this._s().seeking; }
    get readyState() { return this._s().ready; }
    get networkState() { return this._s().ready ? 1 : 2; }
    get error() { return this._s().error; }
    get volume() { return this._s().volume; }
    set volume(v) { const s = this._s(); s.volume = Math.min(1, Math.max(0, +v || 0)); this._ask('volume', s.volume); }
    get muted() { return this._s().muted; }
    set muted(v) { const s = this._s(); s.muted = !!v; this._ask('muted', s.muted ? 1 : 0); }
    get autoplay() { return this.hasAttribute('autoplay'); }
    set autoplay(v) { this.toggleAttribute('autoplay', !!v); }
    get loop() { return this.hasAttribute('loop'); }
    set loop(v) { this.toggleAttribute('loop', !!v); this._ask('loop', v ? 1 : 0); }
    get controls() { return this.hasAttribute('controls'); }
    set controls(v) { this.toggleAttribute('controls', !!v); }
    get playbackRate() { return 1; }
    set playbackRate(v) {}
    get buffered() {
      if (this._ms) return this._ms._buffered();
      const d = this._s().d; return timeRanges(d > 0 ? [[0, d]] : []);
    }
    get played() { return this.buffered; }
    get seekable() { return this.buffered; }
  }
  HTMLMediaElement.HAVE_NOTHING = 0; HTMLMediaElement.HAVE_METADATA = 1; HTMLMediaElement.HAVE_CURRENT_DATA = 2;
  HTMLMediaElement.HAVE_FUTURE_DATA = 3; HTMLMediaElement.HAVE_ENOUGH_DATA = 4;
  let videoFullscreenAvailable = false, fullscreenVideo = null, fullscreenRequest = null, nextFullscreenRequest = 0;
  function askVideoFullscreen(video, entering) {
    if (!videoFullscreenAvailable || !video.isConnected || fullscreenRequest) {
      return Promise.reject(domError('Video fullscreen is not available.', 'NotAllowedError'));
    }
    return new Promise((resolve, reject) => {
      const id = ++nextFullscreenRequest;
      if (H(OP.MEDIA, video._id, entering ? 'fullscreen-enter' : 'fullscreen-exit', '' + id) !== '1') {
        reject(domError('Video fullscreen is not available.', 'NotAllowedError'));
        return;
      }
      fullscreenRequest = { id, resolve, reject };
    });
  }

  class HTMLVideoElement extends HTMLMediaElement {
    get videoWidth() { return this._s().w; }
    get videoHeight() { return this._s().h; }
    get poster() { const h = this.getAttribute('poster'); return h === null ? '' : resolveUrl(h); }
    set poster(v) { this.setAttribute('poster', v); }
    getVideoPlaybackQuality() { return { creationTime: performance.now(), totalVideoFrames: this._s().frames, droppedVideoFrames: 0, corruptedVideoFrames: 0, totalFrameDelay: 0 }; }
    requestPictureInPicture() { return Promise.reject(domError('Picture-in-Picture is not available.', 'NotSupportedError')); }
  }
  reflect(HTMLVideoElement, ['width', 'height']);
  class HTMLAudioElement extends HTMLMediaElement {}
  function Audio(src) {
    const a = document.createElement('audio');
    if (src !== undefined) a.src = src;
    return a;
  }
  // ---- Camera and microphone (Media Capture and Streams) ----
  // getUserMedia asks the browser, which asks the person in its own bar (pages cannot
  // draw over it) and keeps the answer for the site. The browser runs the devices; a
  // page holds tracks, and tells the browser which kinds it still uses.
  const captureAsks = new Map();
  let captureSeq = 0;
  const liveTracks = new Set();
  const liveElements = new Set();
  const trackId = () => crypto.randomUUID();
  const GROUP = 'sexos';
  function captureUse() {
    let a = false, v = false, s = false;
    // Only the devices' own tracks hold them (not a canvas's or a Web Audio node's).
    for (const t of liveTracks) if (t.enabled) { if (t._src === 'mic') a = true; else if (t._src === 'camera') v = true; else if (t._src === 'screen') s = true; }
    H(OP.CAPTURE, 'use', a ? '1' : '0', v ? '1' : '0', s ? '1' : '0');
    for (const el of liveElements) el._live();
  }
  class MediaStreamTrack extends EventTarget {
    // `src` names what the browser takes the track's pictures or sound from: 'camera',
    // 'mic', 'canvas:N' (captureStream) or 'audio:N' (a Web Audio destination node).
    constructor(kind, label, deviceId, settings, src) {
      super();
      this.kind = kind; this.label = label || ''; this.id = trackId(); this.contentHint = ''; this._src = src || '';
      this._dev = deviceId || ''; this._settings = settings || {}; this._c = {};
      this._enabled = true; this._muted = false; this.readyState = 'live';
      this.onended = null; this.onmute = null; this.onunmute = null;
      liveTracks.add(this);
    }
    get enabled() { return this._enabled; }
    set enabled(v) { v = !!v; if (v === this._enabled) return; this._enabled = v; if (this.readyState === 'live') { captureUse(); recorderTracks(); } }
    get muted() { return this._muted; }
    stop() {
      if (this.readyState === 'ended') return;
      this.readyState = 'ended'; liveTracks.delete(this); captureUse(); recorderTracks();
    }
    clone() {
      const t = new MediaStreamTrack(this.kind, this.label, this._dev, this._settings, this._src);
      t._c = Object.assign({}, this._c); t._enabled = this._enabled; t._muted = this._muted;
      if (this.readyState === 'ended') { t.readyState = 'ended'; liveTracks.delete(t); }
      // A Web Audio stream's track is not a device.
      if (this._tap !== undefined) { t._tap = this._tap; liveTracks.delete(t); }
      return t;
    }
    getSettings() {
      const s = this._settings;
      if (this.kind === 'video' && this._src === 'screen') {
        const w = s.width || 0, h = s.height || 0;
        return { deviceId: this._dev, groupId: GROUP, width: w, height: h, aspectRatio: h ? w / h : 0, frameRate: s.frameRate || 15, resizeMode: 'crop-and-scale',
          displaySurface: s.displaySurface || 'monitor', logicalSurface: true, cursor: 'always' };
      }
      if (this.kind === 'video') {
        const w = s.width || 0, h = s.height || 0;
        return { deviceId: this._dev, groupId: GROUP, width: w, height: h, aspectRatio: h ? w / h : 0, frameRate: s.frameRate || 30, facingMode: 'user', resizeMode: 'none' };
      }
      return { deviceId: this._dev, groupId: GROUP, sampleRate: 48000, sampleSize: 16, channelCount: 2, latency: 0.01,
        echoCancellation: this._c.echoCancellation === true, autoGainControl: this._c.autoGainControl === true, noiseSuppression: this._c.noiseSuppression === true };
    }
    getConstraints() { return Object.assign({}, this._c); }
    getCapabilities() {
      const s = this._settings;
      if (this.kind === 'video') return { deviceId: this._dev, groupId: GROUP, width: { min: 1, max: s.width || 0 }, height: { min: 1, max: s.height || 0 },
        aspectRatio: { min: 0.001, max: s.width || 1 }, frameRate: { min: 1, max: s.frameRate || 30 }, facingMode: ['user'], resizeMode: ['none'] };
      return { deviceId: this._dev, groupId: GROUP, sampleRate: { min: 48000, max: 48000 }, sampleSize: { min: 16, max: 16 }, channelCount: { min: 1, max: 2 },
        echoCancellation: [false], autoGainControl: [false], noiseSuppression: [false], latency: { min: 0.01, max: 0.01 } };
    }
    applyConstraints(c) { this._c = Object.assign({}, c && typeof c === 'object' ? c : {}); return Promise.resolve(); }
    // The browser ended it (device gone, permission taken back, page hid it).
    _end() {
      if (this.readyState === 'ended') return;
      this.readyState = 'ended'; liveTracks.delete(this);
      this.dispatchEvent(new Event('ended'));
      for (const el of liveElements) el._live();
      recorderTracks();
    }
    _mute(on) {
      if (this._muted === on || this.readyState === 'ended') return;
      this._muted = on; this.dispatchEvent(new Event(on ? 'mute' : 'unmute'));
    }
  }
  class MediaStreamTrackEvent extends Event {
    constructor(type, init) { super(type, init); this.track = init && init.track || null; }
  }
  class MediaStream extends EventTarget {
    constructor(arg) {
      super();
      this.id = trackId(); this._t = [];
      this.onaddtrack = null; this.onremovetrack = null; this.onactive = null; this.oninactive = null;
      const list = arg instanceof MediaStream ? arg.getTracks() : (arg && typeof arg[Symbol.iterator] === 'function') ? Array.from(arg) : [];
      for (const t of list) if (t instanceof MediaStreamTrack && !this._t.includes(t)) this._t.push(t);
    }
    get active() { return this._t.some(t => t.readyState === 'live'); }
    getTracks() { return this._t.slice(); }
    getAudioTracks() { return this._t.filter(t => t.kind === 'audio'); }
    getVideoTracks() { return this._t.filter(t => t.kind === 'video'); }
    getTrackById(id) { return this._t.find(t => t.id === String(id)) || null; }
    addTrack(t) {
      if (!(t instanceof MediaStreamTrack)) throw new TypeError("Failed to execute 'addTrack' on 'MediaStream': parameter 1 is not of type 'MediaStreamTrack'.");
      if (this._t.includes(t)) return;
      this._t.push(t); for (const el of liveElements) if (el._srcObject === this) el._live();
    }
    removeTrack(t) {
      const i = this._t.indexOf(t); if (i < 0) return;
      this._t.splice(i, 1); for (const el of liveElements) if (el._srcObject === this) el._live();
    }
    clone() { return new MediaStream(this._t.map(t => t.clone())); }
  }
  class MediaDeviceInfo {
    constructor(kind, label, deviceId, groupId) { this.kind = kind; this.label = label; this.deviceId = deviceId; this.groupId = groupId; }
    toJSON() { return { deviceId: this.deviceId, kind: this.kind, label: this.label, groupId: this.groupId }; }
  }
  class InputDeviceInfo extends MediaDeviceInfo {
    getCapabilities() { return { deviceId: this.deviceId, groupId: this.groupId }; }
  }
  // A constraint names a device exactly: { deviceId: { exact: id } } or 'id' or ['id'].
  function wantedDevice(c) {
    if (!c || typeof c !== 'object') return '';
    let d = c.deviceId;
    if (d && typeof d === 'object' && !Array.isArray(d)) d = d.exact !== undefined ? d.exact : d.ideal;
    if (Array.isArray(d)) d = d[0];
    return d === undefined || d === null ? '' : String(d).replace(/[\t\n]/g, ' ');
  }
  const CAPTURE_ERRORS = {
    denied: ['Permission denied', 'NotAllowedError'],
    none: ['Requested device not found', 'NotFoundError'],
    busy: ['Could not start video source', 'NotReadableError'],
  };
  class MediaDevices extends EventTarget {
    constructor() { super(); this.ondevicechange = null; }
    enumerateDevices() {
      const text = H(OP.CAPTURE, 'devices') || '';
      const list = [];
      for (const line of text.split('\n')) {
        if (!line) continue;
        const [kind, id, label, group] = line.split('\t');
        list.push(kind === 'audiooutput' ? new MediaDeviceInfo(kind, label || '', id || '', group || '') : new InputDeviceInfo(kind, label || '', id || '', group || ''));
      }
      return Promise.resolve(list);
    }
    getSupportedConstraints() {
      return { deviceId: true, groupId: true, width: true, height: true, aspectRatio: true, frameRate: true, facingMode: true, resizeMode: true,
        sampleRate: true, sampleSize: true, channelCount: true, echoCancellation: true, autoGainControl: true, noiseSuppression: true, latency: true };
    }
    getUserMedia(c) {
      if (c === undefined || c === null || typeof c !== 'object') c = {};
      const want = k => c[k] !== undefined && c[k] !== false && c[k] !== null;
      const a = want('audio'), v = want('video');
      if (!a && !v) return Promise.reject(new TypeError("Failed to execute 'getUserMedia' on 'MediaDevices': At least one of audio and video must be requested"));
      if (H(OP.CAPTURE, 'secure') !== '1') return Promise.reject(domError('Permission denied', 'NotAllowedError'));
      const id = ++captureSeq;
      return new Promise((resolve, reject) => {
        captureAsks.set(id, { resolve, reject, a, v, c });
        H(OP.CAPTURE, 'ask', String(id), a ? '1' : '0', v ? '1' : '0', wantedDevice(c.audio), wantedDevice(c.video));
      });
    }
    // The Shell asks the person, in its own picker over the desktop (the page and the
    // browser only ask): one window, or the entire screen. No sound is shared yet.
    getDisplayMedia(c) {
      if (c === undefined || c === null) c = {};
      if (typeof c !== 'object') return Promise.reject(new TypeError("Failed to execute 'getDisplayMedia' on 'MediaDevices': The provided value is not of type 'DisplayMediaStreamOptions'."));
      if (c.video === false) return Promise.reject(new TypeError("Failed to execute 'getDisplayMedia' on 'MediaDevices': video must be requested"));
      const exact = v => v && typeof v === 'object' && (v.min !== undefined || v.exact !== undefined);
      if (c.video && typeof c.video === 'object' && Object.values(c.video).some(exact)) return Promise.reject(new TypeError("Failed to execute 'getDisplayMedia' on 'MediaDevices': min and exact are not allowed"));
      if (H(OP.CAPTURE, 'secure') !== '1') return Promise.reject(domError('Permission denied', 'NotAllowedError'));
      const id = ++captureSeq;
      return new Promise((resolve, reject) => {
        captureAsks.set(id, { resolve, reject, a: false, v: true, c: { video: c.video }, screen: true });
        H(OP.CAPTURE, 'display', String(id));
      });
    }
  }
  const mediaDevices = new MediaDevices();
  // 'capture\tID\tRESULT\tAUDIO_LABEL\tAUDIO_ID\tVIDEO_LABEL\tVIDEO_ID\tW\tH\tFPS'
  function captureAnswer(f) {
    const id = +f[1], ask = captureAsks.get(id);
    if (!ask) return;
    captureAsks.delete(id);
    if (f[2] !== 'ok') { const [m, n] = CAPTURE_ERRORS[f[2]] || CAPTURE_ERRORS.denied; ask.reject(domError(m, n)); return; }
    const tracks = [];
    if (ask.a) { const t = new MediaStreamTrack('audio', f[3], f[4], {}, 'mic'); t._c = typeof ask.c.audio === 'object' ? Object.assign({}, ask.c.audio) : {}; tracks.push(t); }
    if (ask.v) { const t = new MediaStreamTrack('video', f[5], f[6], { width: +f[7] || 0, height: +f[8] || 0, frameRate: +f[9] || 30, displaySurface: f[10] }, ask.screen ? 'screen' : 'camera'); if (ask.screen) t.contentHint = 'detail'; t._c = typeof ask.c.video === 'object' ? Object.assign({}, ask.c.video) : {}; tracks.push(t); }
    captureUse();
    ask.resolve(new MediaStream(tracks));
  }
  // KIND 'audio', 'video' (the camera) or 'screen' (the person stopped sharing).
  const deviceOf = kind => kind === 'audio' ? 'mic' : kind === 'screen' ? 'screen' : 'camera';
  function captureGone(kind) { for (const t of Array.from(liveTracks)) if (t._src === deviceOf(kind)) t._end(); }
  function captureMute(kind, on) { for (const t of liveTracks) if (t._src === deviceOf(kind)) t._mute(on); }
  class PermissionStatus extends EventTarget {
    constructor(name, state) { super(); this.name = name; this.state = state; this.onchange = null; }
  }
  function permissionQuery(d) {
    const name = d && d.name;
    if (name === undefined) return Promise.reject(new TypeError("Failed to execute 'query' on 'Permissions': required member name is undefined."));
    const state = name === 'camera' || name === 'microphone' ? (H(OP.CAPTURE, 'state', name) || 'prompt') : 'prompt';
    return Promise.resolve(new PermissionStatus(String(name), state));
  }
  // ---- WebRTC (RTCPeerConnection) ----
  // The browser runs ICE, DTLS-SRTP, RTP and the codecs (sex-rtc); the page holds the
  // objects and their state, and hears what happens as `rtc\tID\t...` dispatches.
  // A remote track's pictures are the live source `rtc:ID:N`, which a <video> shows.
  // Data channels need SCTP, which is not here yet: createDataChannel gives a channel
  // that stays 'connecting'.
  const peers = new Map();
  function rtcCall(...a) {
    const r = H(OP.RTC, ...a.map(x => x === undefined || x === null ? '' : String(x)));
    if (r === null || r === undefined) throw domError('The peer connection is gone.', 'InvalidStateError');
    if (r[0] === '!') {
      const t = r.indexOf('\t'), n = r.slice(1, t), m = r.slice(t + 1);
      throw n === 'TypeError' ? new TypeError(m) : domError(m, n);
    }
    return JSON.parse(r);
  }
  const rtcTry = f => { try { return Promise.resolve(f()); } catch (e) { return Promise.reject(e); } };
  // What the browser sends for a local track: the camera, the microphone, or nothing
  // (a remote track is not forwarded).
  function rtcSource(t) {
    if (!t) return '';
    if (t._src === 'camera' || t._src === 'screen' || t._src === 'mic') return t._src;
    if (t._tap !== undefined) return 'tap:' + t._tap;
    return '';
  }
  const rtcEncodings = list => (list || []).map(e => [e.rid || '', e.active === false ? 0 : 1, e.maxBitrate || '', e.scaleResolutionDownBy || '', e.maxFramerate || ''].join(',')).join(';');
  const RTC_DIRECTIONS = ['sendrecv', 'sendonly', 'recvonly', 'inactive'];
  const RTC_CODECS = {
    audio: [['audio/opus', 48000, 2, 'minptime=10;useinbandfec=1'], ['audio/PCMU', 8000, 1], ['audio/PCMA', 8000, 1]],
    video: [['video/VP8', 90000], ['video/VP9', 90000], ['video/H264', 90000, 0, 'level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f']],
  };
  function rtcCapabilities(kind) {
    const list = RTC_CODECS[kind];
    if (!list) return null;
    return {
      codecs: list.map(([mimeType, clockRate, channels, sdpFmtpLine]) => Object.assign({ mimeType, clockRate }, channels ? { channels } : {}, sdpFmtpLine ? { sdpFmtpLine } : {})),
      headerExtensions: [{ uri: 'http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time' }, { uri: 'http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01' }, { uri: 'urn:ietf:params:rtp-hdrext:sdes:mid' }],
    };
  }
  class RTCSessionDescription {
    constructor(init) {
      init = init || {};
      this.type = init.type === undefined ? '' : String(init.type);
      this.sdp = init.sdp === undefined || init.sdp === null ? '' : String(init.sdp);
    }
    toJSON() { return { type: this.type, sdp: this.sdp }; }
  }
  class RTCIceCandidate {
    constructor(init) {
      init = init || {};
      const mid = init.sdpMid === undefined ? null : init.sdpMid, index = init.sdpMLineIndex === undefined ? null : init.sdpMLineIndex;
      if (mid === null && index === null) throw new TypeError("Failed to construct 'RTCIceCandidate': sdpMid and sdpMLineIndex are both null.");
      this.candidate = init.candidate === undefined || init.candidate === null ? '' : String(init.candidate);
      this.sdpMid = mid === null ? null : String(mid); this.sdpMLineIndex = index === null ? null : +index;
      this.usernameFragment = init.usernameFragment === undefined ? null : init.usernameFragment;
      const w = this.candidate.replace(/^(a=)?candidate:/, '').split(/\s+/);
      const at = k => { const i = w.indexOf(k); return i >= 8 && i + 1 < w.length ? w[i + 1] : null; };
      const ok = w.length >= 8 && w[6] === 'typ';
      this.foundation = ok ? w[0] : null; this.component = ok ? (w[1] === '1' ? 'rtp' : 'rtcp') : null;
      this.protocol = ok ? w[2].toLowerCase() : null; this.priority = ok ? +w[3] : null;
      this.address = ok ? w[4] : null; this.port = ok ? +w[5] : null; this.type = ok ? w[7] : null;
      this.relatedAddress = at('raddr'); this.relatedPort = at('rport') === null ? null : +at('rport'); this.tcpType = at('tcptype');
    }
    toJSON() { return { candidate: this.candidate, sdpMid: this.sdpMid, sdpMLineIndex: this.sdpMLineIndex, usernameFragment: this.usernameFragment }; }
  }
  class RTCPeerConnectionIceEvent extends Event {
    constructor(type, init) { super(type, init); this.candidate = init && init.candidate || null; this.url = init && init.url || null; }
  }
  class RTCPeerConnectionIceErrorEvent extends Event {
    constructor(type, init) { super(type, init); init = init || {}; this.address = init.address || null; this.port = init.port || null; this.url = init.url || ''; this.errorCode = init.errorCode || 0; this.errorText = init.errorText || ''; }
  }
  class RTCTrackEvent extends Event {
    constructor(type, init) { super(type, init); init = init || {}; this.receiver = init.receiver || null; this.track = init.track || null; this.streams = init.streams || []; this.transceiver = init.transceiver || null; }
  }
  class RTCDataChannelEvent extends Event {
    constructor(type, init) { super(type, init); this.channel = init && init.channel || null; }
  }
  class RTCStatsReport extends Map {}
  class RTCCertificate {
    constructor(fp) { this.expires = Date.now() + 30 * 86400000; this._fp = fp; }
    getFingerprints() { return this._fp ? [{ algorithm: 'sha-256', value: this._fp }] : []; }
  }
  class RTCRtpSender {
    constructor(tr, track) { this._tr = tr; this.track = track || null; this.transport = null; this.rtcpTransport = null; this.dtmf = null; this._enc = [{ active: true }]; this._tid = 0; }
    replaceTrack(t) {
      return rtcTry(() => {
        const tr = this._tr;
        if (tr._pc._closed) throw domError("The RTCPeerConnection's signalingState is 'closed'.", 'InvalidStateError');
        if (t && t.kind !== tr._kind) throw new TypeError("Failed to execute 'replaceTrack' on 'RTCRtpSender': The track kind does not match the sender kind.");
        this.track = t || null;
        rtcCall('replace', tr._pc._id, tr._i, rtcSource(t), t ? t.id : '');
      });
    }
    getParameters() {
      return { transactionId: String(++this._tid), encodings: this._enc.map(e => Object.assign({}, e)), headerExtensions: [], rtcp: { cname: '', reducedSize: true },
        codecs: this._tr._codecs.slice(), degradationPreference: 'balanced' };
    }
    setParameters(p) {
      return rtcTry(() => {
        const enc = p && p.encodings;
        if (!Array.isArray(enc) || enc.length !== this._enc.length) throw domError("Failed to execute 'setParameters' on 'RTCRtpSender': Read-only field modified in setParameters().", 'InvalidModificationError');
        for (const e of enc) if (e.scaleResolutionDownBy !== undefined && !(e.scaleResolutionDownBy >= 1)) throw new RangeError("Failed to execute 'setParameters' on 'RTCRtpSender': Attempted to set RtpParameters scaleResolutionDownBy to an invalid value. scaleResolutionDownBy must be >= 1.0");
        this._enc = enc.map((e, i) => Object.assign({}, e, { rid: this._enc[i].rid }));
        if (this._enc.length === 1 && !this._enc[0].rid) delete this._enc[0].rid;
        rtcCall('params', this._tr._pc._id, this._tr._i, rtcEncodings(this._enc));
      });
    }
    setStreams(...streams) { this._tr._streams = streams; }
    getStats() { return this._tr._pc.getStats(this.track); }
    static getCapabilities(kind) { return rtcCapabilities(kind); }
  }
  class RTCRtpReceiver {
    constructor(tr, track) { this._tr = tr; this.track = track; this.transport = null; this.rtcpTransport = null; this.jitterBufferTarget = null; }
    getParameters() { return { headerExtensions: [], rtcp: { cname: '', reducedSize: true }, codecs: this._tr._codecs.slice() }; }
    getContributingSources() { return []; }
    getSynchronizationSources() { return []; }
    getStats() { return this._tr._pc.getStats(this.track); }
    static getCapabilities(kind) { return rtcCapabilities(kind); }
  }
  class RTCRtpTransceiver {
    constructor(pc, i, kind, track) {
      this._pc = pc; this._i = i; this._kind = kind; this._mid = null; this._dir = 'sendrecv'; this._cur = null; this._stopped = false; this._codecs = [];
      // The track the far side sends: muted until its media comes.
      const rt = new MediaStreamTrack(kind, 'remote ' + kind, '', kind === 'video' ? { width: 0, height: 0, frameRate: 30 } : {});
      liveTracks.delete(rt); rt._src = 'rtc:' + pc._id + ':' + i; rt._muted = true;
      this.sender = new RTCRtpSender(this, track); this.receiver = new RTCRtpReceiver(this, rt);
    }
    get mid() { return this._mid; }
    get direction() { return this._dir; }
    set direction(d) {
      if (!RTC_DIRECTIONS.includes(d)) throw new TypeError("The provided value '" + d + "' is not a valid enum value of type RTCRtpTransceiverDirection.");
      if (this._pc._closed || this._stopped) throw domError('The transceiver is stopped.', 'InvalidStateError');
      if (d === this._dir) return;
      this._dir = d; rtcCall('direction', this._pc._id, this._i, d); this._pc._needed();
    }
    get currentDirection() { return this._stopped ? 'stopped' : this._cur; }
    get stopped() { return this._stopped; }
    stop() {
      if (this._stopped) return;
      rtcCall('stop', this._pc._id, this._i); this._stopped = true; this._dir = 'stopped';
      this.receiver.track._end(); this._pc._needed();
    }
    setCodecPreferences(codecs) {
      const list = Array.from(codecs || []);
      const known = (RTC_CODECS[this._kind] || []).map(c => c[0].toLowerCase());
      for (const c of list) if (!c || !known.includes(String(c.mimeType).toLowerCase()) && !/\/(rtx|red|ulpfec)$/i.test(c.mimeType))
        throw domError("Failed to execute 'setCodecPreferences' on 'RTCRtpTransceiver': Invalid codec preferences: Missing codec from codec capabilities.", 'InvalidModificationError');
      rtcCall('prefs', this._pc._id, this._i, list.map(c => c.mimeType).join(','));
    }
  }
  class RTCDataChannel extends EventTarget {
    constructor(label, o) {
      super(); o = o || {};
      this.label = String(label); this.ordered = o.ordered !== false; this.maxPacketLifeTime = o.maxPacketLifeTime ?? null; this.maxRetransmits = o.maxRetransmits ?? null;
      this.protocol = o.protocol || ''; this.negotiated = !!o.negotiated; this.id = o.id ?? null; this.readyState = 'connecting';
      this.bufferedAmount = 0; this.bufferedAmountLowThreshold = 0; this.binaryType = 'arraybuffer';
      this.onopen = this.onclose = this.onclosing = this.onerror = this.onmessage = this.onbufferedamountlow = null;
    }
    send() { throw domError("Failed to execute 'send' on 'RTCDataChannel': RTCDataChannel.readyState is not 'open'", 'InvalidStateError'); }
    close() { if (this.readyState === 'closed') return; this.readyState = 'closed'; setTimeout(() => this.dispatchEvent(new Event('close')), 0); }
  }
  const RTC_EVENTS = ['icecandidate', 'icecandidateerror', 'icegatheringstatechange', 'iceconnectionstatechange', 'connectionstatechange', 'signalingstatechange', 'negotiationneeded', 'track', 'datachannel'];
  class RTCPeerConnection extends EventTarget {
    constructor(config) {
      super();
      config = config === undefined || config === null ? {} : config;
      const servers = [];
      for (const s of config.iceServers || []) {
        const urls = s.urls !== undefined ? s.urls : s.url;
        for (const u of typeof urls === 'string' ? [urls] : Array.from(urls || [])) {
          if (/^turns?:/i.test(u) && (s.username === undefined || s.credential === undefined)) throw domError("Failed to construct 'RTCPeerConnection': Both username and credential are required when the URL scheme is \"turn\" or \"turns\".", 'InvalidAccessError');
          servers.push([String(u).replace(/[\t\n]/g, ''), String(s.username || '').replace(/[\t\n]/g, ''), String(s.credential || '').replace(/[\t\n]/g, '')].join('\t'));
        }
      }
      const r = rtcCall('new', servers.join('\n'), config.iceTransportPolicy === 'relay' ? 'relay' : 'all');
      this._id = r.id; this._fp = r.fingerprint;
      this._cfg = Object.assign({ iceServers: [], iceTransportPolicy: 'all', bundlePolicy: 'balanced', rtcpMuxPolicy: 'require', iceCandidatePoolSize: 0 }, config);
      this._tr = []; this._st = { sig: 'stable', ice: 'new', gather: 'new', conn: 'new' }; this._closed = false; this._neg = false; this._streams = new Map();
      for (const e of RTC_EVENTS) this['on' + e] = null;
      this.canTrickleIceCandidates = true; this.sctp = null;
      peers.set(this._id, this);
    }
    static generateCertificate(alg) {
      const name = alg && (typeof alg === 'string' ? alg : alg.name);
      if (name && !/^(ECDSA|RSASSA-PKCS1-v1_5)$/i.test(name)) return Promise.reject(domError('The algorithm is not supported.', 'NotSupportedError'));
      return Promise.resolve(new RTCCertificate(''));
    }
    get signalingState() { return this._closed ? 'closed' : this._st.sig; }
    get iceConnectionState() { return this._closed ? 'closed' : this._st.ice; }
    get iceGatheringState() { return this._st.gather; }
    get connectionState() { return this._closed ? 'closed' : this._st.conn; }
    _desc(k) {
      if (this._closed && !this._lastDesc) return null;
      const d = this._closed ? this._lastDesc : (this._lastDesc = rtcCall('desc', this._id));
      return d[k] ? new RTCSessionDescription(d[k]) : null;
    }
    get localDescription() { return this._desc('local'); }
    get remoteDescription() { return this._desc('remote'); }
    get currentLocalDescription() { return this._desc('currentLocal'); }
    get currentRemoteDescription() { return this._desc('currentRemote'); }
    get pendingLocalDescription() { return this._desc('pendingLocal'); }
    get pendingRemoteDescription() { return this._desc('pendingRemote'); }
    getConfiguration() { return Object.assign({}, this._cfg); }
    setConfiguration(c) { if (this._closed) throw domError("The RTCPeerConnection's signalingState is 'closed'.", 'InvalidStateError'); this._cfg = Object.assign({}, this._cfg, c || {}); }
    _live() { if (this._closed) throw domError("Failed to execute on 'RTCPeerConnection': The RTCPeerConnection's signalingState is 'closed'.", 'InvalidStateError'); }
    // The browser's state: transceivers and the four states, firing what changed.
    _sync(st) {
      if (!st) return;
      st.t.forEach(t => {
        let tr = this._tr[t.i];
        if (!tr) { tr = this._tr[t.i] = new RTCRtpTransceiver(this, t.i, t.kind, null); }
        tr._mid = t.mid; tr._cur = t.cur; tr._codecs = t.codecs;
        if (!tr._stopped) tr._dir = t.dir;
        if (t.stopped && !tr._stopped) { tr._stopped = true; tr._dir = 'stopped'; tr.receiver.track._end(); }
      });
      this._needState = st.needed;
      if (st.sig !== this._st.sig) {
        this._st.sig = st.sig; this.dispatchEvent(new Event('signalingstatechange'));
        if (st.sig === 'stable' && st.needed) this._needed();
      }
      this._set('gather', st.gather, 'icegatheringstatechange');
      this._set('ice', st.ice, 'iceconnectionstatechange');
      this._set('conn', st.conn, 'connectionstatechange');
    }
    _set(k, v, ev) { if (this._st[k] !== v && !this._closed) { this._st[k] = v; this.dispatchEvent(new Event(ev)); } }
    // negotiationneeded: once per change, in a task, while stable.
    _needed() {
      if (this._neg || this._closed) return;
      this._neg = true;
      setTimeout(() => {
        this._neg = false;
        if (this._closed || this._st.sig !== 'stable') return;
        const st = rtcCall('state', this._id);
        if (st.needed) this.dispatchEvent(new Event('negotiationneeded'));
      }, 0);
    }
    _sdp(verb, legacy) {
      const p = rtcTry(() => { this._live(); const r = rtcCall(verb, this._id); this._sync(r.state); return new RTCSessionDescription({ type: verb, sdp: r.sdp }); });
      if (typeof legacy[0] === 'function') { p.then(legacy[0], legacy[1]); return Promise.resolve(); }
      return p;
    }
    createOffer(...a) { return this._sdp('offer', a); }
    createAnswer(...a) { return this._sdp('answer', a); }
    _set_desc(verb, d, cb) {
      const p = rtcTry(() => {
        this._live();
        d = d || {};
        let type = d.type;
        if (verb === 'local' && !type) type = this._st.sig === 'have-remote-offer' || this._st.sig === 'have-local-pranswer' ? 'answer' : 'offer';
        if (verb === 'remote' && !type) throw new TypeError("Failed to execute 'setRemoteDescription' on 'RTCPeerConnection': Failed to read the 'type' property from 'RTCSessionDescriptionInit': Required member is undefined.");
        const r = rtcCall(verb, this._id, type, d.sdp || '');
        this._lastDesc = null;
        this._sync(r.state);
        // Tracks the far side now sends: `track` events, with their streams.
        for (const i of r.tracks || []) {
          const tr = this._tr[i], st = r.state.t[i], track = tr.receiver.track;
          const streams = (st.rstreams || []).map(id => {
            let s = this._streams.get(id);
            if (!s) { s = new MediaStream(); s.id = id; this._streams.set(id, s); }
            if (!s._t.includes(track)) { s._t.push(track); s.dispatchEvent(new MediaStreamTrackEvent('addtrack', { track })); }
            return s;
          });
          this.dispatchEvent(new RTCTrackEvent('track', { receiver: tr.receiver, track, streams, transceiver: tr }));
        }
      });
      if (typeof cb[0] === 'function') { p.then(cb[0], cb[1]); return Promise.resolve(); }
      return p;
    }
    setLocalDescription(d, ...cb) { return this._set_desc('local', d, cb); }
    setRemoteDescription(d, ...cb) { return this._set_desc('remote', d, cb); }
    addIceCandidate(c, ...cb) {
      const p = rtcTry(() => {
        this._live();
        if (c && c.sdpMid === null && c.sdpMLineIndex === null && c.candidate) throw new TypeError("Failed to execute 'addIceCandidate' on 'RTCPeerConnection': Candidate missing values for both sdpMid and sdpMLineIndex");
        const line = c && c.candidate ? String(c.candidate) : '';
        rtcCall('candidate', this._id, line, c && c.sdpMid);
      });
      if (typeof cb[0] === 'function') { p.then(cb[0], cb[1]); return Promise.resolve(); }
      return p;
    }
    _candidate(mid, line) {
      const index = Math.max(0, this._tr.findIndex(t => t._mid === mid));
      const candidate = line ? new RTCIceCandidate({ candidate: line, sdpMid: mid, sdpMLineIndex: index }) : null;
      this._lastDesc = null;
      this.dispatchEvent(new RTCPeerConnectionIceEvent('icecandidate', { candidate }));
    }
    getTransceivers() { return this._tr.slice(); }
    getSenders() { return this._tr.filter(t => !t._stopped).map(t => t.sender); }
    getReceivers() { return this._tr.filter(t => !t._stopped).map(t => t.receiver); }
    addTrack(track, ...streams) {
      this._live();
      if (!(track instanceof MediaStreamTrack)) throw new TypeError("Failed to execute 'addTrack' on 'RTCPeerConnection': parameter 1 is not of type 'MediaStreamTrack'.");
      if (this._tr.some(t => !t._stopped && t.sender.track === track)) throw domError("Failed to execute 'addTrack' on 'RTCPeerConnection': A sender already exists for the track.", 'InvalidAccessError');
      const r = rtcCall('addtrack', this._id, track.kind, 'sendrecv', rtcSource(track), streams.map(s => s.id).join(','), track.id, '');
      this._sync(r.state);
      const tr = this._tr[r.index];
      tr.sender.track = track; tr._streams = streams;
      this._needed();
      return tr.sender;
    }
    removeTrack(sender) {
      this._live();
      if (!(sender instanceof RTCRtpSender)) throw new TypeError("Failed to execute 'removeTrack' on 'RTCPeerConnection': parameter 1 is not of type 'RTCRtpSender'.");
      const tr = this._tr.find(t => t.sender === sender);
      if (!tr) throw domError("Failed to execute 'removeTrack' on 'RTCPeerConnection': The sender was not created by this peer connection.", 'InvalidAccessError');
      if (!sender.track) return;
      sender.track = null;
      this._sync(rtcCall('removetrack', this._id, tr._i).state);
      this._needed();
    }
    addTransceiver(what, init) {
      this._live();
      init = init || {};
      const track = what instanceof MediaStreamTrack ? what : null;
      const kind = track ? track.kind : String(what);
      if (kind !== 'audio' && kind !== 'video') throw new TypeError("Failed to execute 'addTransceiver' on 'RTCPeerConnection': The provided value '" + kind + "' is not a valid enum value of type MediaStreamTrackKind.");
      const dir = init.direction || 'sendrecv';
      if (!RTC_DIRECTIONS.includes(dir)) throw new TypeError("The provided value '" + dir + "' is not a valid enum value of type RTCRtpTransceiverDirection.");
      const enc = Array.isArray(init.sendEncodings) && init.sendEncodings.length ? init.sendEncodings : [{ active: true }];
      for (const e of enc) if (e.scaleResolutionDownBy !== undefined && !(e.scaleResolutionDownBy >= 1)) throw new RangeError("Failed to execute 'addTransceiver' on 'RTCPeerConnection': Attempted to set RtpParameters scaleResolutionDownBy to an invalid value. scaleResolutionDownBy must be >= 1.0");
      const streams = Array.from(init.streams || []);
      const r = rtcCall('addtransceiver', this._id, kind, dir, rtcSource(track), streams.map(s => s.id).join(','), track ? track.id : crypto.randomUUID(), rtcEncodings(enc));
      this._sync(r.state);
      const tr = this._tr[r.index];
      tr.sender.track = track; tr.sender._enc = enc.map(e => Object.assign({ active: true }, e)); tr._streams = streams;
      this._needed();
      return tr;
    }
    createDataChannel(label, o) {
      this._live();
      if (o && o.id !== undefined && (o.id < 0 || o.id > 65534)) throw new TypeError("Failed to execute 'createDataChannel' on 'RTCPeerConnection': RTCDataChannelInit.id is out of range.");
      if (o && o.maxPacketLifeTime !== undefined && o.maxRetransmits !== undefined) throw new TypeError("Failed to execute 'createDataChannel' on 'RTCPeerConnection': RTCDataChannelInit can not have both maxPacketLifeTime and maxRetransmits set.");
      return new RTCDataChannel(label === undefined ? '' : label, o);
    }
    restartIce() { if (!this._closed) { rtcCall('restart', this._id); this._needed(); } }
    getStats(selector) {
      return rtcTry(() => {
        const list = this._closed ? [] : rtcCall('stats', this._id).stats;
        const now = performance.now();
        return new RTCStatsReport(list.map(s => { s.timestamp = now; return [s.id, s]; }));
      });
    }
    close() {
      if (this._closed) return;
      try { this._lastDesc = rtcCall('desc', this._id); } catch (e) {}
      try { rtcCall('close', this._id); } catch (e) {}
      this._closed = true; this._st.ice = 'closed'; this._st.conn = 'closed'; this._st.sig = 'closed';
      for (const t of this._tr) { t._stopped = true; t._dir = 'stopped'; t.receiver.track._end(); }
      peers.delete(this._id);
    }
  }
  function rtcEvent(f) {
    const pc = peers.get(+f[1]);
    if (!pc || pc._closed) return;
    switch (f[2]) {
      case 'candidate': pc._candidate(f[3], f.slice(4).join('\t')); break;
      case 'gathering': pc._set('gather', f[3], 'icegatheringstatechange'); break;
      case 'ice': pc._set('ice', f[3], 'iceconnectionstatechange'); break;
      case 'connection': pc._set('conn', f[3], 'connectionstatechange'); break;
      case 'unmute': { const tr = pc._tr[+f[3]]; if (tr) { tr.receiver.track._mute(false); for (const el of liveElements) el._live(); } break; }
    }
  }
  // ---- Web Audio ----
  // The graph runs in the browser (crates/sex-webaudio), not here: script builds it
  // over OP.AUDIO and reads analysers, renders and decodes over OP.AUDIO_DATA. Node
  // and context ids are the browser's.
  const AH = (...a) => H(OP.AUDIO, ...a.map(String));
  const AB = (...a) => H(OP.AUDIO_DATA | 0x10000, ...a.map(x => x instanceof ArrayBuffer ? x : String(x)));
  const audioContexts = new Map();
  const f32Bytes = a => { const f = a instanceof Float32Array ? a : Float32Array.from(a); return f.buffer.slice(f.byteOffset, f.byteOffset + f.byteLength); };
  const finite = (v, what) => { v = +v; if (!Number.isFinite(v)) throw new TypeError(`Failed to set the '${what}' property: The provided float value is non-finite.`); return v; };
  const notNegative = (v, what) => { v = finite(v, what); if (v < 0) throw new RangeError(`The ${what} provided (${v}) is less than the minimum bound (0).`); return v; };
  class AudioParam {
    constructor(node, index, def, min, max, rate) {
      this._n = node; this._i = index; this._v = def; this._auto = false;
      this.defaultValue = def; this.minValue = min; this.maxValue = max; this.automationRate = rate || 'a-rate';
    }
    _ask(verb, ...a) { this._auto = this._auto || verb !== 'value'; AH('param', this._n._ctx._id, this._n._id, this._i, verb, ...a); return this; }
    get value() { if (this._auto) { const v = AH('get', this._n._ctx._id, this._n._id, this._i); if (v !== null) return +v; } return Math.fround(this._v); }
    set value(v) { v = finite(v, 'value'); this._v = v; this._ask('value', v); }
    setValueAtTime(v, t) { return this._ask('set', finite(v, 'value'), notNegative(t, 'startTime')); }
    linearRampToValueAtTime(v, t) { return this._ask('linear', finite(v, 'value'), notNegative(t, 'endTime')); }
    exponentialRampToValueAtTime(v, t) {
      v = finite(v, 'value');
      if (v === 0) throw new RangeError("Failed to execute 'exponentialRampToValueAtTime' on 'AudioParam': The float target value provided (0) should not be in the range (-1.40130e-45, 1.40130e-45).");
      return this._ask('exp', v, notNegative(t, 'endTime'));
    }
    setTargetAtTime(v, t, c) { return this._ask('target', finite(v, 'target'), notNegative(t, 'startTime'), notNegative(c, 'timeConstant')); }
    setValueCurveAtTime(values, t, d) {
      const list = Array.from(values || [], Number);
      if (list.length < 2) throw domError("Failed to execute 'setValueCurveAtTime' on 'AudioParam': The curve length provided (" + list.length + ') is less than the minimum bound (2).', 'InvalidStateError');
      return this._ask('curve', '', notNegative(t, 'startTime'), list.join(','), notNegative(d, 'duration'));
    }
    cancelScheduledValues(t) { return this._ask('cancel', notNegative(t, 'cancelTime')); }
    cancelAndHoldAtTime(t) { return this._ask('hold', notNegative(t, 'cancelTime')); }
  }
  const BIG = 3.4028234663852886e38;
  class AudioNode extends EventTarget {
    constructor(ctx, kind, opt, inputs, outputs, cc, cm, ci) {
      super();
      if (!(ctx instanceof BaseAudioContext)) throw new TypeError("Failed to construct 'AudioNode': parameter 1 is not of type 'BaseAudioContext'.");
      this._ctx = ctx;
      if (kind === null) this._id = 0;
      else {
        const r = AH('node', ctx._id, kind, opt === undefined ? '' : opt);
        if (r === null) throw domError('The audio graph is full or this node is not supported', 'NotSupportedError');
        const [id, tap] = r.split('\t'); this._id = +id; if (tap !== undefined) this._tap = +tap;
      }
      this.numberOfInputs = inputs; this.numberOfOutputs = outputs;
      this._cc = cc; this._cm = cm; this._ci = ci;
    }
    get context() { return this._ctx; }
    get channelCount() { return this._cc; }
    set channelCount(v) {
      v = v >>> 0;
      if (AH('set', this._ctx._id, this._id, 'count', v) !== '1') throw domError(`The channel count provided (${v}) is outside the range [1, 32].`, 'NotSupportedError');
      this._cc = v;
    }
    get channelCountMode() { return this._cm; }
    set channelCountMode(v) { if (!['max', 'clamped-max', 'explicit'].includes(v)) return; AH('set', this._ctx._id, this._id, 'mode', v); this._cm = v; }
    get channelInterpretation() { return this._ci; }
    set channelInterpretation(v) { if (!['speakers', 'discrete'].includes(v)) return; AH('set', this._ctx._id, this._id, 'interp', v); this._ci = v; }
    _opts(o) {
      if (!o) return this;
      if (o.channelCount !== undefined) this.channelCount = o.channelCount;
      if (o.channelCountMode !== undefined) this.channelCountMode = o.channelCountMode;
      if (o.channelInterpretation !== undefined) this.channelInterpretation = o.channelInterpretation;
      return this;
    }
    connect(dest, output, input) {
      output = output === undefined ? 0 : output >>> 0; input = input === undefined ? 0 : input >>> 0;
      if (dest instanceof AudioParam) {
        if (dest._n._ctx !== this._ctx) throw domError("Failed to execute 'connect' on 'AudioNode': cannot connect to an AudioParam belonging to a different audio context.", 'InvalidAccessError');
        if (AH('connectparam', this._ctx._id, this._id, output, dest._n._id, dest._i) !== '1') throw domError(`Failed to execute 'connect' on 'AudioNode': output index (${output}) exceeds number of outputs (${this.numberOfOutputs}).`, 'IndexSizeError');
        return undefined;
      }
      if (!(dest instanceof AudioNode)) throw new TypeError("Failed to execute 'connect' on 'AudioNode': Overload resolution failed.");
      if (dest._ctx !== this._ctx) throw domError("Failed to execute 'connect' on 'AudioNode': cannot connect to an AudioNode belonging to a different audio context.", 'InvalidAccessError');
      if (AH('connect', this._ctx._id, this._id, output, dest._id, input) !== '1') throw domError(`Failed to execute 'connect' on 'AudioNode': output index (${output}) or input index (${input}) is out of range.`, 'IndexSizeError');
      return dest;
    }
    disconnect(a, b, c) {
      const o = v => v === undefined ? '' : v >>> 0;
      if (a === undefined) AH('disconnect', this._ctx._id, this._id, '', '', '', '');
      else if (typeof a === 'number') AH('disconnect', this._ctx._id, this._id, o(a), '', '', '');
      else if (a instanceof AudioParam) AH('disconnect', this._ctx._id, this._id, o(b), a._n._id, '', a._i);
      else if (a instanceof AudioNode) AH('disconnect', this._ctx._id, this._id, o(b), a._id, o(c), '');
      else throw new TypeError("Failed to execute 'disconnect' on 'AudioNode': Overload resolution failed.");
    }
  }
  class AudioDestinationNode extends AudioNode {
    constructor(ctx, channels) { super(ctx, null, '', 1, 0, channels, 'explicit', 'speakers'); this.maxChannelCount = channels; }
  }
  class AudioScheduledSourceNode extends AudioNode {
    constructor(ctx, kind, opt) { super(ctx, kind, opt, 0, 1, 2, 'max', 'speakers'); this.onended = null; this._started = false; }
    start(when, ...rest) {
      if (this._started) throw domError("Failed to execute 'start' on 'AudioScheduledSourceNode': cannot call start more than once.", 'InvalidStateError');
      when = when === undefined ? 0 : notNegative(when, 'when');
      this._started = true; this._ctx._sources.set(this._id, this);
      this._start(when, ...rest);
    }
    _start(when) { AH('start', this._ctx._id, this._id, when); }
    stop(when) {
      if (!this._started) throw domError("Failed to execute 'stop' on 'AudioScheduledSourceNode': cannot call stop without calling start first.", 'InvalidStateError');
      AH('stop', this._ctx._id, this._id, when === undefined ? 0 : notNegative(when, 'when'));
    }
  }
  class GainNode extends AudioNode {
    constructor(ctx, o) { super(ctx, 'gain', '', 1, 1, 2, 'max', 'speakers'); this.gain = new AudioParam(this, 0, 1, -BIG, BIG); if (o && o.gain !== undefined) this.gain.value = o.gain; this._opts(o); }
  }
  const OSC_TYPES = ['sine', 'square', 'sawtooth', 'triangle'];
  class OscillatorNode extends AudioScheduledSourceNode {
    constructor(ctx, o) {
      super(ctx, 'oscillator');
      const nyq = ctx.sampleRate / 2;
      this.frequency = new AudioParam(this, 0, 440, -nyq, nyq); this.detune = new AudioParam(this, 1, 0, -153600, 153600);
      this._type = 'sine';
      if (o) {
        if (o.frequency !== undefined) this.frequency.value = o.frequency;
        if (o.detune !== undefined) this.detune.value = o.detune;
        if (o.periodicWave) this.setPeriodicWave(o.periodicWave); else if (o.type !== undefined) this.type = o.type;
        this._opts(o);
      }
    }
    get type() { return this._type; }
    set type(v) {
      if (v === 'custom') throw domError("Failed to set the 'type' property on 'OscillatorNode': 'type' cannot be set directly to 'custom'.  Use setPeriodicWave() to create a custom Oscillator type.", 'InvalidStateError');
      if (!OSC_TYPES.includes(v)) return;
      this._type = v; AH('set', this._ctx._id, this._id, 'type', v);
    }
    setPeriodicWave(w) {
      if (!(w instanceof PeriodicWave)) throw new TypeError("Failed to execute 'setPeriodicWave' on 'OscillatorNode': parameter 1 is not of type 'PeriodicWave'.");
      AB('wave', this._ctx._id, this._id, f32Bytes(w._real), f32Bytes(w._imag), w._normalize ? '1' : '0');
      this._type = 'custom';
    }
  }
  class PeriodicWave {
    constructor(ctx, o) {
      o = o || {};
      const n = Math.max(o.real ? o.real.length : 0, o.imag ? o.imag.length : 0, 2);
      if (o.real && o.imag && o.real.length !== o.imag.length) throw domError("Failed to construct 'PeriodicWave': length of real array and imag array must match.", 'IndexSizeError');
      this._real = new Float32Array(n); this._imag = new Float32Array(n);
      if (o.real) this._real.set(o.real); else if (!o.imag) this._imag[1] = 1;
      if (o.imag) this._imag.set(o.imag);
      this._normalize = !o.disableNormalization;
    }
  }
  class AudioBuffer {
    constructor(o) {
      o = o || {};
      const ch = o.numberOfChannels === undefined ? 1 : o.numberOfChannels >>> 0, len = o.length >>> 0, rate = +o.sampleRate;
      if (ch < 1 || ch > 32) throw domError(`Failed to construct 'AudioBuffer': The number of channels provided (${ch}) is outside the range [1, 32].`, 'NotSupportedError');
      if (len < 1) throw domError(`Failed to construct 'AudioBuffer': The number of frames provided (${len}) is less than or equal to the minimum bound (0).`, 'NotSupportedError');
      if (!(rate >= 3000 && rate <= 768000)) throw domError(`Failed to construct 'AudioBuffer': The sample rate provided (${rate}) is outside the range [3000, 768000].`, 'NotSupportedError');
      this.numberOfChannels = ch; this.length = len; this.sampleRate = rate;
      this._ch = o._planes || Array.from({ length: ch }, () => new Float32Array(len));
      this._ver = 0;
    }
    get duration() { return this.length / this.sampleRate; }
    getChannelData(i) {
      if (!(i >= 0 && i < this.numberOfChannels)) throw domError(`Failed to execute 'getChannelData' on 'AudioBuffer': channel index (${i}) exceeds number of channels (${this.numberOfChannels})`, 'IndexSizeError');
      this._ver++; return this._ch[i | 0];
    }
    copyFromChannel(dest, ch, start) {
      if (!(ch >= 0 && ch < this.numberOfChannels)) throw domError('channel index out of range', 'IndexSizeError');
      start = start >>> 0; const src = this._ch[ch | 0];
      if (start < src.length) dest.set(src.subarray(start, start + dest.length));
    }
    copyToChannel(src, ch, start) {
      if (!(ch >= 0 && ch < this.numberOfChannels)) throw domError('channel index out of range', 'IndexSizeError');
      start = start >>> 0; const dst = this._ch[ch | 0];
      if (start < dst.length) dst.set(src.subarray(0, dst.length - start), start);
      this._ver++;
    }
    _bytes() {
      const all = new Float32Array(this.numberOfChannels * this.length);
      for (let k = 0; k < this.numberOfChannels; k++) all.set(this._ch[k], k * this.length);
      return all.buffer;
    }
  }
  class AudioBufferSourceNode extends AudioScheduledSourceNode {
    constructor(ctx, o) {
      super(ctx, 'buffersource');
      this.playbackRate = new AudioParam(this, 0, 1, -BIG, BIG, 'k-rate'); this.detune = new AudioParam(this, 1, 0, -BIG, BIG, 'k-rate');
      this._buffer = null; this._sent = -1; this._loop = false; this._ls = 0; this._le = 0;
      if (o) {
        if (o.buffer !== undefined) this.buffer = o.buffer;
        if (o.playbackRate !== undefined) this.playbackRate.value = o.playbackRate;
        if (o.detune !== undefined) this.detune.value = o.detune;
        if (o.loop !== undefined) this.loop = o.loop;
        if (o.loopStart !== undefined) this.loopStart = o.loopStart;
        if (o.loopEnd !== undefined) this.loopEnd = o.loopEnd;
      }
    }
    get buffer() { return this._buffer; }
    set buffer(b) {
      if (b !== null && !(b instanceof AudioBuffer)) throw new TypeError("Failed to set the 'buffer' property on 'AudioBufferSourceNode': The provided value is not of type 'AudioBuffer'.");
      this._buffer = b; this._sent = -1; this._send();
    }
    // The browser gets the buffer's samples when it is set and again if the page
    // may have changed them since (getChannelData, copyToChannel).
    _send() {
      const b = this._buffer;
      if (!b || this._sent === b._ver) return;
      AB('buffer', this._ctx._id, this._id, b.numberOfChannels, b.sampleRate, b._bytes());
      this._sent = b._ver;
    }
    get loop() { return this._loop; }
    set loop(v) { this._loop = !!v; AH('set', this._ctx._id, this._id, 'loop', this._loop ? 1 : 0); }
    get loopStart() { return this._ls; }
    set loopStart(v) { this._ls = finite(v, 'loopStart'); AH('set', this._ctx._id, this._id, 'loopStart', this._ls); }
    get loopEnd() { return this._le; }
    set loopEnd(v) { this._le = finite(v, 'loopEnd'); AH('set', this._ctx._id, this._id, 'loopEnd', this._le); }
    _start(when, offset, duration) {
      this._send();
      AH('start', this._ctx._id, this._id, when, offset === undefined ? 0 : notNegative(offset, 'offset'), duration === undefined ? '' : notNegative(duration, 'duration'));
    }
  }
  class ConstantSourceNode extends AudioScheduledSourceNode {
    constructor(ctx, o) { super(ctx, 'constant'); this.offset = new AudioParam(this, 0, 1, -BIG, BIG); if (o && o.offset !== undefined) this.offset.value = o.offset; }
  }
  const FILTER_TYPES = ['lowpass', 'highpass', 'bandpass', 'lowshelf', 'highshelf', 'peaking', 'notch', 'allpass'];
  class BiquadFilterNode extends AudioNode {
    constructor(ctx, o) {
      super(ctx, 'biquad', '', 1, 1, 2, 'max', 'speakers');
      this.frequency = new AudioParam(this, 0, 350, 0, ctx.sampleRate / 2); this.detune = new AudioParam(this, 1, 0, -153600, 153600);
      this.Q = new AudioParam(this, 2, 1, -BIG, BIG); this.gain = new AudioParam(this, 3, 0, -BIG, 1541);
      this._type = 'lowpass';
      if (o) {
        if (o.type !== undefined) this.type = o.type;
        for (const k of ['frequency', 'detune', 'Q', 'gain']) if (o[k] !== undefined) this[k].value = o[k];
        this._opts(o);
      }
    }
    get type() { return this._type; }
    set type(v) { if (!FILTER_TYPES.includes(v)) return; this._type = v; AH('set', this._ctx._id, this._id, 'type', v); }
    getFrequencyResponse(hz, mag, phase) {
      if (!(hz instanceof Float32Array) || !(mag instanceof Float32Array) || !(phase instanceof Float32Array)) throw new TypeError("Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': parameters must be Float32Arrays.");
      if (mag.length < hz.length || phase.length < hz.length) throw domError('array lengths do not match', 'InvalidAccessError');
      const r = AB('response', this._ctx._id, this._id, f32Bytes(hz));
      if (!r) return;
      const f = new Float32Array(r), n = hz.length;
      mag.set(f.subarray(0, n)); phase.set(f.subarray(n, 2 * n));
    }
  }
  class DelayNode extends AudioNode {
    constructor(ctx, o) {
      const max = o && o.maxDelayTime !== undefined ? +o.maxDelayTime : 1;
      if (!(max > 0 && max < 180)) throw domError(`Failed to construct 'DelayNode': The max delay time provided (${max}) is outside the range (0, 180).`, 'NotSupportedError');
      super(ctx, 'delay', max, 1, 1, 2, 'max', 'speakers');
      this.delayTime = new AudioParam(this, 0, 0, 0, max);
      if (o && o.delayTime !== undefined) this.delayTime.value = o.delayTime;
      this._opts(o);
    }
  }
  class StereoPannerNode extends AudioNode {
    constructor(ctx, o) { super(ctx, 'panner', '', 1, 1, 2, 'clamped-max', 'speakers'); this.pan = new AudioParam(this, 0, 0, -1, 1); if (o && o.pan !== undefined) this.pan.value = o.pan; this._opts(o); }
  }
  class ChannelSplitterNode extends AudioNode {
    constructor(ctx, o) {
      const n = o && o.numberOfOutputs !== undefined ? o.numberOfOutputs >>> 0 : 6;
      if (n < 1 || n > 32) throw domError(`Failed to construct 'ChannelSplitterNode': The number of outputs provided (${n}) is outside the range [1, 32].`, 'IndexSizeError');
      super(ctx, 'splitter', n, 1, n, n, 'explicit', 'discrete');
    }
  }
  class ChannelMergerNode extends AudioNode {
    constructor(ctx, o) {
      const n = o && o.numberOfInputs !== undefined ? o.numberOfInputs >>> 0 : 6;
      if (n < 1 || n > 32) throw domError(`Failed to construct 'ChannelMergerNode': The number of inputs provided (${n}) is outside the range [1, 32].`, 'IndexSizeError');
      super(ctx, 'merger', n, n, 1, 1, 'explicit', 'speakers');
    }
  }
  class DynamicsCompressorNode extends AudioNode {
    constructor(ctx, o) {
      super(ctx, 'compressor', '', 1, 1, 2, 'clamped-max', 'speakers');
      this.threshold = new AudioParam(this, 0, -24, -100, 0, 'k-rate'); this.knee = new AudioParam(this, 1, 30, 0, 40, 'k-rate');
      this.ratio = new AudioParam(this, 2, 12, 1, 20, 'k-rate'); this.attack = new AudioParam(this, 3, 0.003, 0, 1, 'k-rate');
      this.release = new AudioParam(this, 4, 0.25, 0, 1, 'k-rate');
      if (o) for (const k of ['threshold', 'knee', 'ratio', 'attack', 'release']) if (o[k] !== undefined) this[k].value = o[k];
    }
    get reduction() { return +(AH('reduction', this._ctx._id, this._id) || 0); }
  }
  class AnalyserNode extends AudioNode {
    constructor(ctx, o) {
      super(ctx, 'analyser', '', 1, 1, 2, 'max', 'speakers');
      this._fft = 2048; this._min = -100; this._max = -30; this._smooth = 0.8;
      if (o) {
        if (o.fftSize !== undefined) this.fftSize = o.fftSize;
        if (o.maxDecibels !== undefined) this.maxDecibels = o.maxDecibels;
        if (o.minDecibels !== undefined) this.minDecibels = o.minDecibels;
        if (o.smoothingTimeConstant !== undefined) this.smoothingTimeConstant = o.smoothingTimeConstant;
        this._opts(o);
      }
    }
    get fftSize() { return this._fft; }
    set fftSize(v) {
      v = v >>> 0;
      if (AH('set', this._ctx._id, this._id, 'fftSize', v) !== '1') throw domError(`Failed to set the 'fftSize' property on 'AnalyserNode': The value provided (${v}) is not a power of two, or is outside the range [32, 32768].`, 'IndexSizeError');
      this._fft = v;
    }
    get frequencyBinCount() { return this._fft / 2; }
    get minDecibels() { return this._min; }
    set minDecibels(v) { v = finite(v, 'minDecibels'); if (AH('set', this._ctx._id, this._id, 'minDb', v) !== '1') throw domError(`Failed to set the 'minDecibels' property on 'AnalyserNode': The minDecibels provided (${v}) is greater than or equal to the maximum bound (${this._max}).`, 'IndexSizeError'); this._min = v; }
    get maxDecibels() { return this._max; }
    set maxDecibels(v) { v = finite(v, 'maxDecibels'); if (AH('set', this._ctx._id, this._id, 'maxDb', v) !== '1') throw domError(`Failed to set the 'maxDecibels' property on 'AnalyserNode': The maxDecibels provided (${v}) is less than or equal to the minimum bound (${this._min}).`, 'IndexSizeError'); this._max = v; }
    get smoothingTimeConstant() { return this._smooth; }
    set smoothingTimeConstant(v) { v = finite(v, 'smoothingTimeConstant'); if (AH('set', this._ctx._id, this._id, 'smoothing', v) !== '1') throw domError(`Failed to set the 'smoothingTimeConstant' property on 'AnalyserNode': The smoothing value provided (${v}) is outside the range [0, 1].`, 'IndexSizeError'); this._smooth = v; }
    _read(kind, arr, T) {
      if (!(arr instanceof T)) throw new TypeError(`Failed to execute on 'AnalyserNode': parameter 1 is not of type '${T.name}'.`);
      const r = AB('analyser', this._ctx._id, this._id, kind);
      if (!r) return;
      const src = new T(r);
      arr.set(src.length > arr.length ? src.subarray(0, arr.length) : src);
    }
    getByteFrequencyData(a) { this._read('bf', a, Uint8Array); }
    getFloatFrequencyData(a) { this._read('ff', a, Float32Array); }
    getByteTimeDomainData(a) { this._read('bt', a, Uint8Array); }
    getFloatTimeDomainData(a) { this._read('ft', a, Float32Array); }
  }
  class MediaStreamAudioSourceNode extends AudioNode {
    constructor(ctx, o) {
      const st = o && o.mediaStream;
      if (!(st instanceof MediaStream)) throw new TypeError("Failed to construct 'MediaStreamAudioSourceNode': required member mediaStream is undefined.");
      const t = st.getAudioTracks()[0];
      if (!t) throw domError("Failed to construct 'MediaStreamAudioSourceNode': MediaStream has no audio track", 'InvalidStateError');
      // The microphone is tap 0; a MediaStreamAudioDestinationNode's track names its own.
      super(ctx, 'streamsource', t._tap === undefined ? 0 : t._tap, 0, 1, 2, 'max', 'speakers');
      this.mediaStream = st;
    }
  }
  class MediaElementAudioSourceNode extends AudioNode {
    constructor(ctx, o) {
      const el = o && o.mediaElement;
      if (!(el instanceof HTMLMediaElement)) throw new TypeError("Failed to construct 'MediaElementAudioSourceNode': required member mediaElement is undefined.");
      if (el._audioSource) throw domError("Failed to construct 'MediaElementAudioSourceNode': HTMLMediaElement already connected previously to a different MediaElementSourceNode.", 'InvalidStateError');
      super(ctx, 'elementsource', '', 0, 1, 2, 'max', 'speakers');
      el._audioSource = this; this.mediaElement = el;
    }
  }
  class MediaStreamAudioDestinationNode extends AudioNode {
    constructor(ctx, o) {
      super(ctx, 'streamdestination', '', 1, 0, 2, 'explicit', 'speakers');
      const t = new MediaStreamTrack('audio', 'MediaStreamAudioDestinationNode', '', {});
      // Not the microphone: the browser's capture does not count it. Recording and
      // WebRTC read its sound from the browser's tap `_tap`.
      liveTracks.delete(t); t._tap = this._tap;
      this.stream = new MediaStream([t]);
      this._opts(o);
    }
  }
  class AudioListener {
    constructor(ctx) {
      const p = (i, v) => new AudioParam({ _ctx: ctx, _id: -1 }, i, v, -BIG, BIG);
      this.positionX = p(0, 0); this.positionY = p(1, 0); this.positionZ = p(2, 0);
      this.forwardX = p(3, 0); this.forwardY = p(4, 0); this.forwardZ = p(5, -1); this.upX = p(6, 0); this.upY = p(7, 1); this.upZ = p(8, 0);
    }
    setPosition() {} setOrientation() {}
  }
  class BaseAudioContext extends EventTarget {
    constructor(spec) {
      super();
      if (new.target === BaseAudioContext) throw new TypeError('Illegal constructor');
      const r = spec ? AH('new', '1', spec[0], spec[1], spec[2]) : AH('new', '0');
      if (r === null) throw domError("Failed to construct 'AudioContext': The number of hardware contexts provided (64) is greater than or equal to the maximum bound (64).", 'NotSupportedError');
      const [id, rate] = r.split('\t');
      this._id = +id; this.sampleRate = +rate; this._sources = new Map();
      this._state = spec ? 'suspended' : 'running';
      this.onstatechange = null;
      this.destination = new AudioDestinationNode(this, spec ? spec[0] : 2);
      this.listener = new AudioListener(this);
      audioContexts.set(this._id, this);
    }
    get currentTime() { return +(AH('time', this._id) || 0); }
    get state() { return this._state; }
    _setState(s) { if (s && s !== this._state) { this._state = s; this.dispatchEvent(new Event('statechange')); } }
    createGain() { return new GainNode(this); }
    createOscillator() { return new OscillatorNode(this); }
    createBufferSource() { return new AudioBufferSourceNode(this); }
    createConstantSource() { return new ConstantSourceNode(this); }
    createBiquadFilter() { return new BiquadFilterNode(this); }
    createDelay(max) { return new DelayNode(this, { maxDelayTime: max === undefined ? 1 : max }); }
    createStereoPanner() { return new StereoPannerNode(this); }
    createChannelSplitter(n) { return new ChannelSplitterNode(this, { numberOfOutputs: n === undefined ? 6 : n }); }
    createChannelMerger(n) { return new ChannelMergerNode(this, { numberOfInputs: n === undefined ? 6 : n }); }
    createDynamicsCompressor() { return new DynamicsCompressorNode(this); }
    createAnalyser() { return new AnalyserNode(this); }
    createPeriodicWave(real, imag, o) { return new PeriodicWave(this, Object.assign({ real, imag }, o || {})); }
    createBuffer(ch, len, rate) { return new AudioBuffer({ numberOfChannels: ch, length: len, sampleRate: rate }); }
    decodeAudioData(data, ok, fail) {
      return new Promise((resolve, reject) => {
        const no = (m, n) => { const e = domError(m, n); if (typeof fail === 'function') { try { fail(e); } catch (x) { report(x); } } reject(e); };
        if (!(data instanceof ArrayBuffer)) return no("Failed to execute 'decodeAudioData' on 'BaseAudioContext': parameter 1 is not of type 'ArrayBuffer'.", 'TypeError');
        // The bytes belong to the decoder now (the spec detaches them).
        const bytes = data.slice(0);
        setTimeout(() => {
          const r = AB('decode', this.sampleRate, bytes);
          if (!r || r.byteLength < 12) return no('Unable to decode audio data', 'EncodingError');
          const head = new Uint32Array(r, 0, 3), ch = head[0], rate = head[1], len = head[2];
          if (!len) return no('Unable to decode audio data', 'EncodingError');
          const planes = [];
          for (let k = 0; k < ch; k++) planes.push(new Float32Array(r.slice(12 + k * len * 4, 12 + (k + 1) * len * 4)));
          const buf = new AudioBuffer({ numberOfChannels: ch, length: len, sampleRate: rate, _planes: planes });
          if (typeof ok === 'function') { try { ok(buf); } catch (x) { report(x); } }
          resolve(buf);
        }, 0);
      });
    }
    // The browser said source node `node` finished.
    _ended(node) {
      const n = this._sources.get(node);
      if (!n) return;
      this._sources.delete(node);
      n.dispatchEvent(new Event('ended'));
    }
  }
  class AudioContext extends BaseAudioContext {
    constructor(o) {
      super(null);
      this.baseLatency = 0.005; this.outputLatency = 0.15; this.sinkId = ''; this.onsinkchange = null;
      this._latencyHint = o && o.latencyHint || 'interactive';
    }
    _ask(verb) {
      if (this._state === 'closed') return Promise.reject(domError(`Failed to execute '${verb}' on 'AudioContext': Cannot ${verb} a closed AudioContext.`, 'InvalidStateError'));
      const s = AH('state', this._id, verb);
      return new Promise(resolve => setTimeout(() => { this._setState(s); resolve(); }, 0));
    }
    resume() { return this._ask('resume'); }
    suspend() { return this._ask('suspend'); }
    close() { const p = this._ask('close'); audioContexts.delete(this._id); return p; }
    getOutputTimestamp() { const t = this.currentTime; return { contextTime: Math.max(0, t - this.outputLatency), performanceTime: performance.now() - this.outputLatency * 1000 }; }
    setSinkId(id) { this.sinkId = id; return Promise.resolve(); }
    createMediaStreamSource(st) { return new MediaStreamAudioSourceNode(this, { mediaStream: st }); }
    createMediaElementSource(el) { return new MediaElementAudioSourceNode(this, { mediaElement: el }); }
    createMediaStreamDestination() { return new MediaStreamAudioDestinationNode(this); }
  }
  class OfflineAudioCompletionEvent extends Event {
    constructor(type, init) { super(type, init); this.renderedBuffer = init && init.renderedBuffer || null; }
  }
  class OfflineAudioContext extends BaseAudioContext {
    constructor(a, len, rate) {
      const o = typeof a === 'object' && a !== null ? a : { numberOfChannels: a, length: len, sampleRate: rate };
      const ch = o.numberOfChannels === undefined ? 1 : o.numberOfChannels >>> 0, n = o.length >>> 0, r = +o.sampleRate;
      if (ch < 1 || ch > 32 || n < 1 || !(r >= 3000 && r <= 768000)) throw domError("Failed to construct 'OfflineAudioContext': invalid numberOfChannels, length or sampleRate.", 'NotSupportedError');
      super([ch, n, r]);
      this.length = n; this.oncomplete = null; this._rendering = false;
    }
    startRendering() {
      if (this._rendering) return Promise.reject(domError("Failed to execute 'startRendering' on 'OfflineAudioContext': cannot call startRendering more than once", 'InvalidStateError'));
      this._rendering = true;
      return new Promise((resolve, reject) => setTimeout(() => {
        this._setState('running');
        const r = AB('render', this._id);
        if (!r) { reject(domError('Rendering failed', 'InvalidStateError')); return; }
        const ch = this.destination.channelCount, n = this.length, planes = [];
        for (let k = 0; k < ch; k++) planes.push(new Float32Array(r.slice(k * n * 4, (k + 1) * n * 4)));
        const buf = new AudioBuffer({ numberOfChannels: ch, length: n, sampleRate: this.sampleRate, _planes: planes });
        for (const [id, node] of this._sources) { this._sources.delete(id); node.dispatchEvent(new Event('ended')); }
        this._setState('closed');
        this.dispatchEvent(new OfflineAudioCompletionEvent('complete', { renderedBuffer: buf }));
        resolve(buf);
      }, 0));
    }
    resume() { return Promise.reject(domError('cannot resume an offline context that has not started', 'InvalidStateError')); }
    suspend() { return Promise.reject(domError('suspend is not supported here', 'NotSupportedError')); }
  }
  // 'audio\tended\tCTX\tNODE'
  function audioEvent(f) {
    const c = audioContexts.get(+f[2]);
    if (c && f[1] === 'ended') c._ended(+f[3]);
  }
  // ---- MediaRecorder ----
  // The browser records (WebM: VP8 or VP9 pictures, Opus sound) from the sources the
  // stream's tracks name (MediaStreamTrack `src`); pieces come back as Blobs. A Web
  // Audio MediaStreamAudioDestinationNode's track records once it is made with src
  // 'audio:N' and the browser feeds that node's sound (apps/web recorder.rs feed_audio).
  const recorders = new Map();
  let recorderSeq = 0;
  // A track's source for the browser: '' for none, '-' before it while disabled.
  const trackSource = t => !t || t.readyState !== 'live' || !t._src ? '' : (t.enabled ? '' : '-') + t._src;
  class CanvasCaptureMediaStreamTrack extends MediaStreamTrack {
    constructor(canvas, fps) {
      super('video', '', '', { width: canvas.width, height: canvas.height, frameRate: fps || 30 }, 'canvas:' + canvas._id);
      this.canvas = canvas; this._fps = fps;
    }
    getSettings() { return Object.assign(super.getSettings(), { width: this.canvas.width, height: this.canvas.height, deviceId: '', groupId: '' }); }
    // Pictures go as the canvas draws; asking for one changes nothing.
    requestFrame() {}
  }
  class BlobEvent extends Event {
    constructor(type, init) {
      super(type, init);
      if (!init || !(init.data instanceof Blob)) throw new TypeError("Failed to construct 'BlobEvent': required member data is undefined.");
      this.data = init.data; this.timecode = +init.timecode || 0;
    }
  }
  const recorderState = (r, verb) => domError(`Failed to execute '${verb}' on 'MediaRecorder': The MediaRecorder's state is '${r.state}'.`, 'InvalidStateError');
  class MediaRecorder extends EventTarget {
    constructor(stream, options) {
      super();
      if (!(stream instanceof MediaStream)) throw new TypeError("Failed to construct 'MediaRecorder': parameter 1 is not of type 'MediaStream'.");
      const o = options && typeof options === 'object' ? options : {};
      const mime = o.mimeType === undefined ? '' : String(o.mimeType);
      if (mime && !MediaRecorder.isTypeSupported(mime)) throw domError(`Failed to construct 'MediaRecorder': Unsupported mimeType: ${mime}`, 'NotSupportedError');
      const bits = +o.bitsPerSecond || 0;
      this._stream = stream; this._mime = mime; this._state = 'inactive'; this._id = 0;
      this._abps = Math.round(+o.audioBitsPerSecond || (bits ? Math.min(128000, Math.max(6000, bits / 10)) : 128000));
      this._vbps = Math.round(+o.videoBitsPerSecond || (bits ? Math.max(100000, bits - this._abps) : 2500000));
      this.ondataavailable = this.onstart = this.onstop = this.onpause = this.onresume = this.onerror = null;
    }
    static isTypeSupported(type) { type = String(type); return type === '' || H(OP.RECORDER, 'type', type) === '1'; }
    get stream() { return this._stream; }
    get mimeType() { return this._mime; }
    get state() { return this._state; }
    get videoBitsPerSecond() { return this._vbps; }
    get audioBitsPerSecond() { return this._abps; }
    get audioBitrateMode() { return 'variable'; }
    _sources() {
      const st = this._stream;
      return [trackSource(st.getVideoTracks().find(t => t.readyState === 'live')), trackSource(st.getAudioTracks().find(t => t.readyState === 'live'))];
    }
    start(timeslice) {
      if (this._state !== 'inactive') throw recorderState(this, 'start');
      if (!this._stream.active) throw domError("Failed to execute 'start' on 'MediaRecorder': The MediaRecorder cannot start because there are no audio or video tracks available.", 'NotSupportedError');
      const [v, a] = this._sources();
      const vt = this._stream.getVideoTracks().find(t => t.readyState === 'live');
      const fps = vt ? (vt._fps !== undefined ? vt._fps : vt.getSettings().frameRate) || 30 : 0;
      const slice = timeslice === undefined ? 0 : Math.max(0, Math.round(+timeslice || 0));
      const id = ++recorderSeq;
      const mime = H(OP.RECORDER, 'start', String(id), v, a, this._mime, String(this._vbps), String(this._abps), String(slice), String(Math.round(fps)));
      if (!mime) throw domError("Failed to execute 'start' on 'MediaRecorder': There was an error starting the MediaRecorder.", 'NotSupportedError');
      this._id = id; this._mime = mime; this._state = 'recording'; this._seen = [v, a].join('\t');
      recorders.set(id, this);
    }
    stop() {
      if (this._state === 'inactive') return;
      this._state = 'inactive';
      H(OP.RECORDER, 'stop', String(this._id));
    }
    pause() {
      if (this._state === 'inactive') throw recorderState(this, 'pause');
      if (this._state === 'paused') return;
      this._state = 'paused'; H(OP.RECORDER, 'pause', String(this._id));
      setTimeout(() => this.dispatchEvent(new Event('pause')), 0);
    }
    resume() {
      if (this._state === 'inactive') throw recorderState(this, 'resume');
      if (this._state === 'recording') return;
      this._state = 'recording'; H(OP.RECORDER, 'resume', String(this._id));
      setTimeout(() => this.dispatchEvent(new Event('resume')), 0);
    }
    requestData() {
      if (this._state === 'inactive') throw recorderState(this, 'requestData');
      H(OP.RECORDER, 'data', String(this._id));
    }
  }
  // A track was disabled, enabled or ended: recorders hear of it, and stop once
  // their stream has no live track left (as the specification says).
  function recorderTracks() {
    for (const r of recorders.values()) {
      if (r._state === 'inactive') continue;
      if (!r._stream.active) { r.stop(); continue; }
      const [v, a] = r._sources(), seen = v + '\t' + a;
      if (seen !== r._seen) { r._seen = seen; H(OP.RECORDER, 'sources', String(r._id), v, a); }
    }
  }
  // 'recorder\tID\tstart' | 'data\tBYTES' | 'error\tNAME' | 'stop'
  function recorderEvent(f) {
    const r = recorders.get(+f[1]);
    if (!r) return;
    if (f[2] === 'start') r.dispatchEvent(new Event('start'));
    else if (f[2] === 'data') {
      const bytes = H(OP.RECORDER | 0x10000, 'take', f[1]) || new ArrayBuffer(0);
      r.dispatchEvent(new BlobEvent('dataavailable', { data: new Blob([bytes], { type: r._mime }), timecode: performance.now() }));
    } else if (f[2] === 'error') {
      r._state = 'inactive';
      const e = new Event('error');
      e.error = domError(f[3] === 'NotSupportedError' ? 'This browser cannot record this stream' : 'Recording failed', f[3] || 'UnknownError');
      r.dispatchEvent(e);
    } else if (f[2] === 'stop') {
      recorders.delete(+f[1]); r._state = 'inactive';
      r.dispatchEvent(new Event('stop'));
    }
  }
  function timeRanges(r) {
    const range = i => { if (!(i >= 0 && i < r.length)) throw domError('IndexSizeError'); return r[i]; };
    return { length: r.length, start: i => range(i)[0], end: i => range(i)[1] };
  }
  // Media Source Extensions. The page makes a MediaSource, points a <video> at its
  // object URL and appends byte stream segments to its SourceBuffers; the browser
  // reads their times (for `buffered`) and decodes them as they arrive. Fragmented
  // MP4 with H.264, AV1, AAC or MP3 for now.
  // The byte streams sex-web's MSE reads (crates/sex-web/src/mse.rs: format).
  const MSE_TYPE = /^\s*(video|audio)\/(mp4|webm)\s*(;|$)/i;
  const MSE_CODEC = {
    mp4: /^(avc1|avc3|av01)(\..*)?$|^mp4a(\.40(\.\d+)?|\.6b|\.69)?$|^mp3$/i,
    webm: /^(vp8|vp9|vp09|av01)(\..*)?$|^(opus|vorbis)$/i,
  };
  // Bounded milestones separate player bootstrap from byte-stream decode.
  const mseProbeCounts = Object.create(null);
  function mseProbe(stage, detail, limit = 2) {
    const count = mseProbeCounts[stage] || 0;
    if (count < limit) H(OP.MSE_TRACE, stage, detail === undefined ? '' : String(detail));
    mseProbeCounts[stage] = count + 1;
  }
  function mseSupported(type) {
    type = String(type);
    const t = MSE_TYPE.exec(type);
    if (!t) return false;
    const m = /codecs\s*=\s*"?([^";]*)"?/i.exec(type);
    return !m || m[1].split(',').every(c => MSE_CODEC[t[2].toLowerCase()].test(c.trim()));
  }
  class SourceBuffer extends EventTarget {
    constructor(ms, index, type) {
      super(); this._ms = ms; this._i = index; this._type = type; this._ranges = []; this.updating = false;
      this.mode = 'segments'; this._off = 0; this.appendWindowStart = 0; this.appendWindowEnd = Infinity;
      this.onupdatestart = this.onupdate = this.onupdateend = this.onerror = this.onabort = null;
    }
    get buffered() { return timeRanges(this._ranges); }
    get timestampOffset() { return this._off; }
    set timestampOffset(v) {
      v = +v;
      if (!isFinite(v)) throw new TypeError('timestampOffset must be a number of seconds');
      if (this.updating || !this._attached()) throw domError('InvalidStateError');
      this._off = v; this._ms._ask('offset', this._i + ' ' + v);
    }
    _attached() { return !!this._ms._el && this._ms.sourceBuffers._l.includes(this); }
    _start() {
      if (this._ms.readyState === 'closed' || !this._attached()) throw domError('InvalidStateError');
      if (this.updating) throw domError('InvalidStateError');
      if (this._ms.readyState === 'ended') { this._ms.readyState = 'open'; this._ms._ask('reopen'); }
      this.updating = true;
      this.dispatchEvent(new Event('updatestart'));
    }
    appendBuffer(data) {
      let bytes;
      if (data instanceof ArrayBuffer) bytes = data;
      else if (ArrayBuffer.isView(data)) bytes = data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
      else throw new TypeError('appendBuffer takes an ArrayBuffer or a view');
      this._start();
      if (!this._probedAppend) { this._probedAppend = true; mseProbe('append', this._i + ' bytes=' + bytes.byteLength, 8); }
      H(OP.MEDIA_APPEND, this._ms._el._id, '' + this._i, bytes);
    }
    remove(start, end) {
      if (!(start >= 0) || !(end > start)) throw new TypeError('remove: bad range');
      this._start();
      this._ms._ask('remove', this._i + ' ' + start + ' ' + end);
    }
    abort() {
      if (this._ms.readyState !== 'open' || !this._attached()) throw domError('InvalidStateError');
      this._abort();
    }
    _abort() {
      this._ms._ask('abort', '' + this._i);
      if (this.updating) { this.updating = false; this.dispatchEvent(new Event('abort')); this.dispatchEvent(new Event('updateend')); }
    }
    changeType(type) {
      if (!mseSupported(type)) throw domError('NotSupportedError');
      if (this.updating || !this._attached()) throw domError('InvalidStateError');
      this._type = type; this._ms._ask('type', this._i + ' ' + type);
    }
    // 'mse\tNODE\tINDEX\tOK\tA-B,C-D'
    _done(ok, ranges) {
      this._ranges = ranges ? ranges.split(',').map(r => r.split('-').map(Number)) : [];
      if (!this.updating) return;
      this.updating = false;
      if (!ok) { this.dispatchEvent(new Event('error')); this.dispatchEvent(new Event('updateend')); this._ms.endOfStream('decode'); return; }
      this.dispatchEvent(new Event('update'));
      this.dispatchEvent(new Event('updateend'));
    }
  }
  class SourceBufferList extends EventTarget {
    constructor() { super(); this._l = []; }
    get length() { return this._l.length; }
    item(i) { return this._l[i] || null; }
    [Symbol.iterator]() { return this._l[Symbol.iterator](); }
    _add(buffer) {
      const i = this._l.length;
      this._l.push(buffer);
      Object.defineProperty(this, i, { configurable: true, enumerable: true, get: () => this._l[i] });
    }
    _remove(i) {
      this._l.splice(i, 1);
      delete this[this._l.length];
    }
    _clear() {
      for (let i = 0; i < this._l.length; i++) delete this[i];
      this._l.length = 0;
    }
  }
  class MediaSource extends EventTarget {
    constructor() {
      super(); this.readyState = 'closed'; this._el = null; this._d = NaN; this._nextBuffer = 0;
      this.sourceBuffers = new SourceBufferList(); this.activeSourceBuffers = this.sourceBuffers;
      this.onsourceopen = this.onsourceended = this.onsourceclose = null;
      mseProbe('construct', '', 4);
    }
    static isTypeSupported(type) {
      const ok = mseSupported(type);
      mseProbe(ok ? 'type-yes' : 'type-no', type, 4);
      return ok;
    }
    static get canConstructInDedicatedWorker() { return false; }
    _ask(verb, arg) { if (this._el) this._el._ask(verb, arg); }
    _attach(el) {
      mseProbe('attach', el._id, 4);
      this._el = el; el._ask('mse');
      setTimeout(() => { if (this._el !== el) return; this.readyState = 'open'; mseProbe('sourceopen', el._id, 4); this.dispatchEvent(new Event('sourceopen')); }, 0);
    }
    _detach() {
      this._el = null; this.readyState = 'closed'; this._nextBuffer = 0; this.sourceBuffers._clear();
      this.dispatchEvent(new Event('sourceclose'));
    }
    get duration() { return this._d; }
    set duration(v) {
      v = +v;
      if (!(v >= 0)) throw new TypeError('duration must be a number of seconds');
      if (this.readyState !== 'open') throw domError('InvalidStateError');
      this._d = v; this._ask('duration', v);
    }
    addSourceBuffer(type) {
      if (!mseSupported(type)) throw domError('NotSupportedError');
      if (this.readyState !== 'open') throw domError('InvalidStateError');
      // A list index can change after a removal. The host buffer's identity cannot.
      const sb = new SourceBuffer(this, this._nextBuffer++, String(type));
      this.sourceBuffers._add(sb);
      mseProbe('add', sb._i + ' ' + type, 8);
      this._ask('add', String(type));
      this.sourceBuffers.dispatchEvent(new Event('addsourcebuffer'));
      return sb;
    }
    removeSourceBuffer(sb) {
      const i = this.sourceBuffers._l.indexOf(sb);
      if (i < 0) throw domError('NotFoundError');
      this.sourceBuffers._remove(i);
      sb._abort();
      this._ask('drop', '' + sb._i);
      this.sourceBuffers.dispatchEvent(new Event('removesourcebuffer'));
    }
    endOfStream(error) {
      if (this.readyState !== 'open' || this.sourceBuffers._l.some(b => b.updating)) throw domError('InvalidStateError');
      this.readyState = 'ended'; this._ask('end', error || '');
      if (!error) {
        let end = 0;
        for (const b of this.sourceBuffers._l) for (const r of b._ranges) end = Math.max(end, r[1]);
        if (!(this._d >= end)) this._d = end;
      }
      this.dispatchEvent(new Event('sourceended'));
    }
    setLiveSeekableRange() {}
    clearLiveSeekableRange() {}
    // What every SourceBuffer has: their ranges' intersection.
    _buffered() {
      const lists = this.sourceBuffers._l.map(b => b._ranges);
      if (!lists.length) return timeRanges([]);
      let acc = lists[0];
      for (const l of lists.slice(1)) {
        const out = [];
        for (const a of acc) for (const b of l) { const s = Math.max(a[0], b[0]), e = Math.min(a[1], b[1]); if (e > s) out.push([s, e]); }
        acc = out;
      }
      return timeRanges(acc);
    }
  }
  function mseState(f) {
    const el = wrap(f[1]);
    const sb = el && el._ms && el._ms.sourceBuffers._l.find(b => b._i === +f[2]);
    if (sb) sb._done(f[3] === '1', f[4] || '');
  }
  // 'media\tNODE\tEVENTS\tTIME\tDURATION\tPAUSED\tENDED\tWIDTH\tHEIGHT\tREADY[\tFRAMES]'
  function mediaState(f) {
    const el = wrap(f[1]);
    if (!(el instanceof HTMLMediaElement)) return;
    const s = el._s();
    s.t = +f[3] || 0; s.d = f[4] === '' ? NaN : +f[4]; s.paused = f[5] === '1'; s.ended = f[6] === '1';
    s.w = +f[7] || 0; s.h = +f[8] || 0; s.ready = +f[9] || 0;
    if (f[10] !== undefined) s.frames = +f[10] || 0;
    for (const name of f[2] ? f[2].split(',') : []) {
      if (name === 'error') s.error = { code: 4, message: 'The file could not be played' };
      if (name === 'seeked') {
        // The browser's report can come a frame or two after playing resumed; as in
        // other browsers, seeked sees the time that was asked for.
        s.seeking = false;
        const now = s.t, to = s.seekTo;
        s.seekTo = undefined;
        if (to !== undefined && Math.abs(now - to) < 0.5) s.t = to;
        el.dispatchEvent(new Event(name));
        s.t = now;
        continue;
      }
      // dispatchEvent also runs the on<name> handler property.
      el.dispatchEvent(new Event(name));
    }
  }
  reflect(HTMLMediaElement, ['preload', 'crossOrigin']);
  class HTMLDivElement extends HTMLElement {}
  class HTMLSpanElement extends HTMLElement {}
  class HTMLParagraphElement extends HTMLElement {}
  class HTMLHeadingElement extends HTMLElement {}
  class HTMLScriptElement extends HTMLElement {
    get src() { const h = this.getAttribute('src'); return h === null ? '' : resolveUrl(h); }
    set src(v) { this.setAttribute('src', v); }
    get text() { return this.textContent; }
    set text(v) { this.textContent = v; }
  }
  reflect(HTMLScriptElement, ['type', 'async', 'defer', 'crossOrigin', 'integrity', 'noModule']);
  // A style sheet object over a <style> element. Rules the page inserts (as CSS-in-JS
  // libraries do) are added to the element's text, so the browser styles with them.
  const sheetState = new WeakMap(), adoptionState = new WeakMap();
  function adoption(root) {
    let state = adoptionState.get(root);
    if (state) return state;
    const list = [];
    function publish(next) {
      for (const sheet of next) {
        const info = sheetState.get(sheet);
        if (!info || !info.constructed) throw domError('Only constructed sheets can be adopted.', 'NotAllowedError');
      }
      if (next.length > 256) throw domError('Too many adopted sheets.', 'QuotaExceededError');
      const css = next.filter(s => !s.disabled).map(s => s.cssRules.map(r => r.cssText).join('\n')).join('\n');
      if (H(OP.ADOPTED_STYLES, root._id, css) === '!') throw domError('Adopted styles exceed the page budget.', 'QuotaExceededError');
      for (const sheet of list) sheetState.get(sheet).roots.delete(root);
      list.splice(0, list.length, ...next);
      for (const sheet of list) sheetState.get(sheet).roots.add(root);
    }
    const methods = new Set(['push', 'pop', 'shift', 'unshift', 'splice', 'reverse', 'sort', 'fill', 'copyWithin']);
    let proxy;
    proxy = new Proxy(list, {
      get(target, key, receiver) {
        if (methods.has(key)) return (...args) => {
          const next = target.slice(), result = Array.prototype[key].apply(next, args);
          publish(next); return result === next ? proxy : result;
        };
        return Reflect.get(target, key, receiver);
      },
      set(target, key, value) {
        const next = target.slice();
        if (key === 'length') {
          if (!Number.isInteger(value) || value < 0 || value > target.length) throw new RangeError('Invalid adopted sheet length');
          next.length = value;
        } else if (/^(0|[1-9][0-9]*)$/.test(String(key)) && Number(key) <= target.length) next[key] = value;
        else throw new TypeError('Invalid adopted sheet index');
        publish(next); return true;
      },
      defineProperty() { throw new TypeError('Cannot redefine adopted sheet entries'); },
      deleteProperty(target, key) {
        if (/^(0|[1-9][0-9]*)$/.test(String(key)) && Number(key) < target.length) {
          const next = target.slice(); next.splice(Number(key), 1); publish(next);
        }
        return true;
      }
    });
    state = { list, proxy, publish }; adoptionState.set(root, state); return state;
  }
  class CSSStyleSheet {
    constructor(options, owner) { this.ownerNode = owner || null; this.cssRules = []; sheetState.set(this, { constructed: !owner, roots: new Set(), disabled: !!(options && options.disabled) }); this.media = []; this.title = null; this.type = 'text/css'; }
    get disabled() { return sheetState.get(this).disabled; }
    set disabled(v) { sheetState.get(this).disabled = !!v; this._write(); }
    get rules() { return this.cssRules; }
    get href() { return this.ownerNode && this.ownerNode.localName === 'link' ? this.ownerNode.href : null; }
    insertRule(rule, i) {
      i = i === undefined ? 0 : i >>> 0;
      if (i > this.cssRules.length) throw domError('The index provided is larger than the number of rules.', 'IndexSizeError');
      this.cssRules.splice(i, 0, { cssText: String(rule), parentStyleSheet: this });
      this._write();
      return i;
    }
    deleteRule(i) { this.cssRules.splice(i >>> 0, 1); this._write(); }
    addRule(sel, body, i) { return this.insertRule(sel + ' { ' + body + ' }', i === undefined ? this.cssRules.length : i); }
    removeRule(i) { this.deleteRule(i); }
    replaceSync(text) { this.cssRules = [{ cssText: String(text), parentStyleSheet: this }]; this._write(); }
    replace(text) { this.replaceSync(text); return Promise.resolve(this); }
    _write() {
      for (const root of Array.from(sheetState.get(this).roots)) { const a = adoption(root); a.publish(a.list.slice()); }
      const o = this.ownerNode;
      if (!o || o.localName !== 'style') return;
      if (this._base === undefined) this._base = o.textContent;
      H(OP.SET_TEXT, o._id, this._base + '\n' + this.cssRules.map(r => r.cssText).join('\n'));
    }
  }
  class HTMLStyleElement extends HTMLElement {
    get sheet() { return this.isConnected ? this._sheet || (this._sheet = new CSSStyleSheet(null, this)) : null; }
  }
  class HTMLSlotElement extends HTMLElement {
    get name() { return this.getAttribute('name') || ''; }
    set name(v) { this.setAttribute('name', v); }
    assignedNodes(o) {
      let root = this; while (root.parentNode) root = root.parentNode;
      if (!(root instanceof ShadowRoot)) return [];
      const name = this.name;
      const got = root.host.childNodes.filter(n => n.nodeType === 1 ? (n.getAttribute('slot') || '') === name : !name && n.nodeType === 3);
      return got.length || !(o && o.flatten) ? got : this.childNodes;
    }
    assignedElements(o) { return this.assignedNodes(o).filter(n => n.nodeType === 1); }
    assign() {}
  }
  class HTMLLinkElement extends HTMLElement {
    get href() { const h = this.getAttribute('href'); return h === null ? '' : resolveUrl(h); }
    set href(v) { this.setAttribute('href', v); }
  }
  reflect(HTMLLinkElement, ['rel', 'as', 'type', 'media', 'crossOrigin']);
  // Pages in frames run in an engine of their own; another page's window is a
  // stand-in that carries `postMessage` there through the browser (`to`: -1 for the
  // page around this one, else the iframe element's node).
  class RemoteWindow {
    constructor(to) { this._to = to; }
    postMessage(data, target) {
      const origin = typeof target === 'object' && target !== null ? target.targetOrigin || '/' : target === undefined ? '/' : String(target);
      let json;
      try { json = JSON.stringify(data === undefined ? null : data); } catch (e) { throw domError('The message could not be cloned.', 'DataCloneError'); }
      H(OP.POST_MESSAGE, String(this._to), json === undefined ? 'null' : json, origin === '/' ? location.origin : origin);
    }
    get closed() { return false; }
    get window() { return this; }
    get self() { return this; }
    get frames() { return this; }
    get length() { return 0; }
    get top() { return this._to < 0 ? window.top : window; }
    get parent() { return this._to < 0 ? this : window; }
    get opener() { return null; }
    get location() { const to = this._to; return { set href(v) { if (to < 0) H(OP.NAVIGATE, resolveUrl(v)); }, replace() {}, assign() {} }; }
    focus() {}
    blur() {}
    close() {}
  }
  const remoteWindows = new Map();
  function remoteWindow(to) { let w = remoteWindows.get(to); if (!w) remoteWindows.set(to, w = new RemoteWindow(to)); return w; }
  function frameInfo() { const v = (H(OP.FRAME) || '\t').split('\t'); return { referrer: v[0] || '', parent: v[1] || '' }; }
  class HTMLIFrameElement extends HTMLElement {
    get contentWindow() { return this.isConnected ? remoteWindow(+this._id) : null; }
    // Another origin's document is never reachable from here; same-origin frames
    // also run apart for now.
    get contentDocument() { return null; }
    get src() { const h = this.getAttribute('src'); return h === null ? '' : resolveUrl(h); }
    set src(v) { this.setAttribute('src', v); }
  }
  class HTMLUListElement extends HTMLElement {}
  class HTMLOListElement extends HTMLElement {}
  class HTMLLIElement extends HTMLElement {}
  class HTMLTableElement extends HTMLElement {}
  class HTMLBodyElement extends HTMLElement {}
  class HTMLHeadElement extends HTMLElement {}
  class HTMLHtmlElement extends HTMLElement {}
  class HTMLMetaElement extends HTMLElement {}
  class HTMLTitleElement extends HTMLElement {}
  class HTMLPictureElement extends HTMLElement {}
  class HTMLSourceElement extends HTMLElement {}
  class HTMLDialogElement extends HTMLElement {
    get open() { return this.hasAttribute('open'); }
    set open(v) { this.toggleAttribute('open', !!v); }
    show() { this.open = true; }
    showModal() { this.open = true; }
    close(v) { this.open = false; if (v !== undefined) this.returnValue = v; this.dispatchEvent(new Event('close')); }
  }
  // SVG elements: their own namespace and class, and case-kept tag names (`path`,
  // `linearGradient`), as scripts building icons and controls check.
  const SVG_NS = 'http://www.w3.org/2000/svg', HTML_NS = 'http://www.w3.org/1999/xhtml';
  const SVG_TAGS = new Map(['svg', 'g', 'path', 'circle', 'rect', 'line', 'polyline', 'polygon', 'ellipse', 'defs', 'use', 'symbol',
    'text', 'tspan', 'textPath', 'linearGradient', 'radialGradient', 'stop', 'clipPath', 'mask', 'pattern', 'filter', 'marker',
    'foreignObject', 'desc', 'animate', 'animateTransform', 'feGaussianBlur', 'feOffset', 'feColorMatrix', 'feBlend', 'feFlood',
    'feComposite', 'feMerge', 'feMergeNode', 'feDropShadow', 'switch', 'view'].map(t => [t.toLowerCase(), t]));
  // Names both HTML and SVG use: SVG only inside an <svg>.
  const SVG_SHARED = new Set(['a', 'title', 'image', 'style', 'script']);
  const svgMarked = new Set();
  function svgElement(id, name) {
    const l = name.toLowerCase();
    if (svgMarked.has(id) || SVG_TAGS.has(l)) return true;
    if (!SVG_SHARED.has(l)) return false;
    return H(OP.SVG_CONTEXT, id) === '1';
  }
  class SVGElement extends Element {
    get namespaceURI() { return SVG_NS; }
    get tagName() { const l = this._tag.toLowerCase(); return SVG_TAGS.get(l) || l; }
    get nodeName() { return this.tagName; }
    get localName() { return this.tagName; }
    get ownerSVGElement() { for (let p = this.parentNode; p && p.nodeType === 1; p = p.parentNode) if (p instanceof SVGSVGElement) return p; return null; }
    get viewportElement() { return this.ownerSVGElement; }
    getBBox() { const r = this.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; }
    getCTM() { return null; }
    getScreenCTM() { return null; }
    focus() {}
    blur() {}
  }
  class SVGSVGElement extends SVGElement {
    createSVGPoint() { return { x: 0, y: 0, matrixTransform() { return this; } }; }
    createSVGMatrix() { return { a: 1, b: 0, c: 0, d: 1, e: 0, f: 0, multiply() { return this; }, inverse() { return this; } }; }
  }
  class SVGGraphicsElement extends SVGElement {}
  const ELEMENT_CLASSES = { VIDEO: HTMLVideoElement, AUDIO: HTMLAudioElement, DIV: HTMLDivElement, SPAN: HTMLSpanElement, P: HTMLParagraphElement,
    H1: HTMLHeadingElement, H2: HTMLHeadingElement, H3: HTMLHeadingElement, H4: HTMLHeadingElement, H5: HTMLHeadingElement, H6: HTMLHeadingElement,
    SCRIPT: HTMLScriptElement, STYLE: HTMLStyleElement, LINK: HTMLLinkElement, IFRAME: HTMLIFrameElement, UL: HTMLUListElement, OL: HTMLOListElement,
    LI: HTMLLIElement, TABLE: HTMLTableElement, BODY: HTMLBodyElement, HEAD: HTMLHeadElement, HTML: HTMLHtmlElement, META: HTMLMetaElement,
    TITLE: HTMLTitleElement, PICTURE: HTMLPictureElement, SLOT: HTMLSlotElement, SOURCE: HTMLSourceElement, DIALOG: HTMLDialogElement, SVG: SVGSVGElement,
    A: HTMLAnchorElement, IMG: HTMLImageElement, INPUT: HTMLInputElement, BUTTON: HTMLButtonElement,
    TEMPLATE: HTMLTemplateElement, CANVAS: HTMLCanvasElement, TEXTAREA: HTMLTextAreaElement, SELECT: HTMLSelectElement,
    OPTION: HTMLOptionElement, FORM: HTMLFormElement, LABEL: HTMLLabelElement };

  // A fragment is a detached holder element; inserting it moves its children.
  class DocumentFragment extends Node {
    constructor(tag) { super(+check(H(OP.CREATE_ELEMENT, tag || 'sx-fragment'))); if (!tag) nodes.set(this._id, this); }
    get nodeType() { return 11; }
    get nodeName() { return '#document-fragment'; }
    cloneNode(deep) {
      const copy = new DocumentFragment();
      if (deep) for (const child of this.childNodes) copy.appendChild(child.cloneNode(true));
      return copy;
    }
    get innerHTML() { return H(OP.GET_HTML, this._id, '0'); }
    set innerHTML(v) { H(OP.SET_HTML, this._id, String(v)); }
    getElementById(id) { return this.querySelector('#' + CSS.escape(String(id))); }
  }
  mix(DocumentFragment, ParentMixin);
  // Shadow roots this prelude made. A fragment that ShadyDOM (YouTube) turns into a
  // "shadow root" by swapping its prototype is still a fragment to the DOM: inserting
  // it moves its children, which is how its shadow content reaches the page.
  class ShadowRoot extends DocumentFragment {
    constructor(host, init) {
      super('sx-shadow');
      realShadows.add(this);
      nodes.set(this._id, this);
      this.host = host; this.mode = init.mode; this.delegatesFocus = !!init.delegatesFocus;
      this.slotAssignment = init.slotAssignment || 'named'; this.clonable = !!init.clonable; this.serializable = !!init.serializable;
    }
    get parentNode() { return null; }
    get parentElement() { return null; }
    get innerHTML() { return H(OP.GET_HTML, this._id, '0'); }
    // As on an element: observers hear it and custom elements connect and disconnect.
    set innerHTML(v) {
      if (customByName.size) for (const c of this.childNodes) disconnected(c);
      replacingChildren(this, () => H(OP.SET_HTML, this._id, String(v)));
      if (customByName.size) { if (this.isConnected) connected(this); else upgradeTree(this); }
    }
    set textContent(v) {
      if (customByName.size) for (const c of this.childNodes) disconnected(c);
      replacingChildren(this, () => H(OP.SET_TEXT, this._id, v === null || v === undefined ? '' : String(v)));
    }
    get textContent() { return H(OP.GET_TEXT, this._id); }
    get activeElement() { const a = document._active; return a && this.contains(a) ? a : null; }
    get adoptedStyleSheets() { return adoption(this).proxy; }
    set adoptedStyleSheets(v) { adoption(this).publish(Array.from(v)); }
    get styleSheets() { return this.querySelectorAll('style').map(s => s.sheet); }
    getHTML() { return this.innerHTML; }
    setHTMLUnsafe(h) { this.innerHTML = h; }
    elementFromPoint(x, y) { return document.elementFromPoint(x, y); }
  }

  class Document extends Node {
    constructor() { super(0); this._active = null; this.readyState = 'loading'; this.pointerLockElement = null; this.currentScript = null; }
    get fullscreenEnabled() { return videoFullscreenAvailable; }
    get fullscreenElement() { return fullscreenVideo; }
    get fullscreen() { return fullscreenVideo !== null; }
    exitFullscreen() {
      return fullscreenVideo ? askVideoFullscreen(fullscreenVideo, false) : Promise.resolve();
    }
    get pictureInPictureEnabled() { return false; }
    get pictureInPictureElement() { return null; }
    get adoptedStyleSheets() { return adoption(this).proxy; }
    set adoptedStyleSheets(v) { adoption(this).publish(Array.from(v)); }
    get styleSheets() { return this.querySelectorAll('style').map(s => s.sheet); }
    get timeline() { return documentTimeline; }
    getAnimations() { return animations.filter(a => a.playState === 'running' || a.playState === 'paused'); }
    createRange() { return new Range(); }
    get dir() { return this.documentElement ? this.documentElement.getAttribute('dir') || '' : ''; }
    set dir(v) { if (this.documentElement) this.documentElement.setAttribute('dir', v); }
    get lastModified() { return new Date(startNs).toLocaleString(); }
    get designMode() { return 'off'; }
    set designMode(v) {}
    execCommand() { return false; }
    queryCommandSupported() { return false; }
    get nodeType() { return 9; }
    elementFromPoint(x, y) { const id = H(OP.HIT, String(Math.floor(x)), String(Math.floor(y + window.scrollY))); return id ? wrap(id) : null; }
    elementsFromPoint(x, y) { const e = this.elementFromPoint(x, y); return e ? chain(e) : []; }
    exitPointerLock() { if (mouse.lock) { mouse.lock = null; this.pointerLockElement = null; this.dispatchEvent(new Event('pointerlockchange')); } }
    get nodeName() { return '#document'; }
    get documentElement() { return this.querySelector('html'); }
    get head() { return this.querySelector('head'); }
    get body() { return this.querySelector('body'); }
    get activeElement() { return this._active || this.body; }
    get title() { const t = this.querySelector('title'); return t ? t.textContent.trim() : ''; }
    set title(v) {
      let t = this.querySelector('title');
      if (!t) { t = this.createElement('title'); const h = this.head; if (h) h.appendChild(t); }
      t.textContent = v;
    }
    get domain() { return location.hostname; }
    set domain(v) {
      // This engine keeps each frame in its own domain; do not relax origins.
      if (String(v).toLowerCase() !== location.hostname.toLowerCase()) throw domError('Origin relaxation is unavailable.', 'SecurityError');
    }
    get URL() { return location.href; }
    get location() { return location; }
    set location(v) { location.href = v; }
    get defaultView() { return window; }
    get cookie() { const v = H(OP.COOKIE); return v === null ? '' : v; }
    set cookie(v) { H(OP.COOKIE, String(v)); }
    getElementById(id) { return wrap(H(OP.BY_ID, String(id))); }
    createElement(tag) {
      const id = +check(H(OP.CREATE_ELEMENT, String(tag)));
      const el = wrap(id);
      if (el.localName === 'script') { el._sxFresh = true; freshScripts++; }
      return el;
    }
    createElementNS(ns, tag) {
      tag = String(tag).replace(/^[^:]*:/, '');
      if (ns !== SVG_NS) return this.createElement(tag);
      const id = +check(H(OP.CREATE_ELEMENT, tag));
      svgMarked.add(id);
      return wrap(id);
    }
    createTextNode(t) { return new Text(t); }
    createComment(t) { return new Comment(t); }
    createDocumentFragment() { return new DocumentFragment(); }
    createEvent() { return new Event(''); }
    hasFocus() { return true; }
    get baseURI() { const b = this.querySelector('base[href]'); return b ? new URL(b.getAttribute('href'), location.href).href : location.href; }
    get characterSet() { return 'UTF-8'; }
    get charset() { return 'UTF-8'; }
    get compatMode() { return 'CSS1Compat'; }
    get contentType() { return 'text/html'; }
    get visibilityState() { return 'visible'; }
    get hidden() { return false; }
    get scrollingElement() { return this.documentElement; }
    get referrer() { return frameInfo().referrer; }
    get forms() { return this.querySelectorAll('form'); }
    get images() { return this.querySelectorAll('img'); }
    get links() { return this.querySelectorAll('a[href]'); }
    get scripts() { return this.querySelectorAll('script'); }
    // In a browser document.all is an odd collection that tests as undefined yet is not
    // === undefined. Code relies on both (Polymer's sanitizer: v || v === document.all
    // decides what to check, so undefined compared equal and every unset binding, such as
    // YouTube's hidden="[[data.hideContents]]", became "zClosurez" and hid the results).
    // null keeps both: falsy, == undefined, !== undefined.
    get all() { return null; }
    get implementation() { return implementation; }
    get fonts() { return fonts; }
    createTreeWalker(root, what, filter) { return new TreeWalker(root, what, filter); }
    createNodeIterator(root, what, filter) { return new TreeWalker(root, what, filter); }
    importNode(n, deep) { return n.cloneNode(deep); }
    adoptNode(n) { return n; }
  }
  mix(Document, ParentMixin);
  const document = new Document();
  nodes.set(0, document);

  // Walks a subtree in document order, keeping the nodes the mask and filter accept.
  const NodeFilter = { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1,
    SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128,
    SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024 };
  class TreeWalker {
    constructor(root, what, filter) { this.root = root; this.whatToShow = what === undefined ? 0xFFFFFFFF : what >>> 0; this.filter = filter || null; this.currentNode = root; this.referenceNode = root; }
    _ok(n) {
      if (!(this.whatToShow & (1 << (n.nodeType - 1)))) return 3;
      const f = this.filter; if (!f) return 1;
      return typeof f === 'function' ? f(n) : f.acceptNode(n);
    }
    _next(n) {
      if (n.firstChild) return n.firstChild;
      for (; n && n !== this.root; n = n.parentNode) if (n.nextSibling) return n.nextSibling;
      return null;
    }
    _prev(n) {
      if (n === this.root) return null;
      let p = n.previousSibling;
      if (!p) return n.parentNode;
      while (p.lastChild) p = p.lastChild;
      return p;
    }
    nextNode() { for (let n = this._next(this.currentNode); n; n = this._next(n)) if (this._ok(n) === 1) return (this.currentNode = this.referenceNode = n); return null; }
    previousNode() { for (let n = this._prev(this.currentNode); n; n = this._prev(n)) if (this._ok(n) === 1) return (this.currentNode = this.referenceNode = n); return null; }
    parentNode() { for (let n = this.currentNode; n && n !== this.root; ) { n = n.parentNode; if (n && this._ok(n) === 1) return (this.currentNode = n); } return null; }
    firstChild() { for (let n = this.currentNode.firstChild; n; n = n.nextSibling) if (this._ok(n) === 1) return (this.currentNode = n); return null; }
    lastChild() { for (let n = this.currentNode.lastChild; n; n = n.previousSibling) if (this._ok(n) === 1) return (this.currentNode = n); return null; }
    nextSibling() { for (let n = this.currentNode.nextSibling; n; n = n.nextSibling) if (this._ok(n) === 1) return (this.currentNode = n); return null; }
    previousSibling() { for (let n = this.currentNode.previousSibling; n; n = n.previousSibling) if (this._ok(n) === 1) return (this.currentNode = n); return null; }
    detach() {}
  }

  // A second, detached document (jQuery and sanitizers parse markup into one): its own
  // nodes live in this document's store, unattached.
  class DetachedDocument extends EventTarget {
    constructor(title) {
      super();
      this.documentElement = document.createElement('html');
      this.head = document.createElement('head'); this.body = document.createElement('body');
      this.documentElement.appendChild(this.head); this.documentElement.appendChild(this.body);
      if (title !== undefined) { const t = document.createElement('title'); t.textContent = title; this.head.appendChild(t); }
    }
    get nodeType() { return 9; }
    get baseURI() { return document.baseURI; }
    createElement(t) { return document.createElement(t); }
    createElementNS(ns, t) { return document.createElementNS(ns, t); }
    createTextNode(t) { return document.createTextNode(t); }
    createComment(t) { return document.createComment(t); }
    createDocumentFragment() { return document.createDocumentFragment(); }
    querySelector(s) { return this.documentElement.querySelector(s); }
    querySelectorAll(s) { return this.documentElement.querySelectorAll(s); }
    getElementById(id) { return this.documentElement.querySelector('#' + CSS.escape(id)); }
    getElementsByTagName(t) { return this.documentElement.getElementsByTagName(t); }
    importNode(n, deep) { return n.cloneNode(deep); }
    adoptNode(n) { return n; }
    get title() { const t = this.querySelector('title'); return t ? t.textContent.trim() : ''; }
    get children() { return [this.documentElement]; }
    get firstElementChild() { return this.documentElement; }
  }
  // A string parsed into a document of its own (for HTML, its nodes go in the body; for
  // XML and SVG, the root element is the document element).
  class DOMParser {
    parseFromString(text, type) {
      type = String(type || 'text/html').toLowerCase();
      const d = new DetachedDocument();
      if (type === 'text/html') { d.body.innerHTML = String(text); return d; }
      const holder = document.createElement('div');
      holder.innerHTML = String(text).replace(/^\s*<\?xml[^>]*\?>/, '');
      const root = holder.firstElementChild;
      if (!root) { const e = document.createElement('parsererror'); e.textContent = 'XML parsing error'; d.documentElement = e; return d; }
      root.remove();
      d.documentElement = root; d.head = null; d.body = null;
      return d;
    }
  }
  class XMLSerializer { serializeToString(n) { return n.nodeType === 9 ? n.documentElement.outerHTML : n.nodeType === 1 ? n.outerHTML : n.textContent; } }
  const implementation = {
    createHTMLDocument: title => new DetachedDocument(title),
    createDocument: () => new DetachedDocument(),
    createDocumentType: (name, publicId, systemId) => ({ nodeType: 10, name, publicId, systemId }),
    hasFeature: () => true,
  };
  // Fonts: the browser draws with its own faces, so every face is ready.
  const fonts = Object.assign(new EventTarget(), {
    status: 'loaded', size: 0, ready: Promise.resolve(),
    load: () => Promise.resolve([]), check: () => true, add() {}, delete: () => false, clear() {},
    forEach() {}, has: () => false, values: () => [][Symbol.iterator](), [Symbol.iterator]: () => [][Symbol.iterator](),
  });
  fonts.ready = Promise.resolve(fonts);
  class FontFace {
    constructor(family, source, desc) { this.family = family; this.status = 'loaded'; Object.assign(this, desc || {}); this.loaded = Promise.resolve(this); }
    load() { return Promise.resolve(this); }
  }

  // ---- WebGL ----
  // Calls are queued as commands (fields split by \x1f, commands by \x1e) with their bulk
  // data gathered into one ArrayBuffer, and sent in batches like Canvas 2D. Calls that
  // need an answer flush the batch first and ask the browser (OP.GL_QUERY).
  const GL_CONSTANTS = {
    DEPTH_BUFFER_BIT: 0x100, STENCIL_BUFFER_BIT: 0x400, COLOR_BUFFER_BIT: 0x4000,
    POINTS: 0, LINES: 1, LINE_LOOP: 2, LINE_STRIP: 3, TRIANGLES: 4, TRIANGLE_STRIP: 5, TRIANGLE_FAN: 6,
    ZERO: 0, ONE: 1, SRC_COLOR: 0x300, ONE_MINUS_SRC_COLOR: 0x301, SRC_ALPHA: 0x302, ONE_MINUS_SRC_ALPHA: 0x303,
    DST_ALPHA: 0x304, ONE_MINUS_DST_ALPHA: 0x305, DST_COLOR: 0x306, ONE_MINUS_DST_COLOR: 0x307, SRC_ALPHA_SATURATE: 0x308,
    FUNC_ADD: 0x8006, BLEND_EQUATION: 0x8009, BLEND_EQUATION_RGB: 0x8009, BLEND_EQUATION_ALPHA: 0x883D,
    FUNC_SUBTRACT: 0x800A, FUNC_REVERSE_SUBTRACT: 0x800B, MIN: 0x8007, MAX: 0x8008,
    BLEND_DST_RGB: 0x80C8, BLEND_SRC_RGB: 0x80C9, BLEND_DST_ALPHA: 0x80CA, BLEND_SRC_ALPHA: 0x80CB,
    CONSTANT_COLOR: 0x8001, ONE_MINUS_CONSTANT_COLOR: 0x8002, CONSTANT_ALPHA: 0x8003, ONE_MINUS_CONSTANT_ALPHA: 0x8004, BLEND_COLOR: 0x8005,
    ARRAY_BUFFER: 0x8892, ELEMENT_ARRAY_BUFFER: 0x8893, ARRAY_BUFFER_BINDING: 0x8894, ELEMENT_ARRAY_BUFFER_BINDING: 0x8895,
    STREAM_DRAW: 0x88E0, STATIC_DRAW: 0x88E4, DYNAMIC_DRAW: 0x88E8, BUFFER_SIZE: 0x8764, BUFFER_USAGE: 0x8765,
    CURRENT_VERTEX_ATTRIB: 0x8626, FRONT: 0x404, BACK: 0x405, FRONT_AND_BACK: 0x408,
    CULL_FACE: 0xB44, BLEND: 0xBE2, DITHER: 0xBD0, STENCIL_TEST: 0xB90, DEPTH_TEST: 0xB71, SCISSOR_TEST: 0xC11,
    POLYGON_OFFSET_FILL: 0x8037, SAMPLE_ALPHA_TO_COVERAGE: 0x809E, SAMPLE_COVERAGE: 0x80A0, RASTERIZER_DISCARD: 0x8C89,
    NO_ERROR: 0, INVALID_ENUM: 0x500, INVALID_VALUE: 0x501, INVALID_OPERATION: 0x502, OUT_OF_MEMORY: 0x505, INVALID_FRAMEBUFFER_OPERATION: 0x506,
    CW: 0x900, CCW: 0x901, LINE_WIDTH: 0xB21, ALIASED_POINT_SIZE_RANGE: 0x846D, ALIASED_LINE_WIDTH_RANGE: 0x846E,
    CULL_FACE_MODE: 0xB45, FRONT_FACE: 0xB46, DEPTH_RANGE: 0xB70, DEPTH_WRITEMASK: 0xB72, DEPTH_CLEAR_VALUE: 0xB73, DEPTH_FUNC: 0xB74,
    STENCIL_CLEAR_VALUE: 0xB91, STENCIL_FUNC: 0xB92, STENCIL_FAIL: 0xB94, STENCIL_PASS_DEPTH_FAIL: 0xB95, STENCIL_PASS_DEPTH_PASS: 0xB96,
    STENCIL_REF: 0xB97, STENCIL_VALUE_MASK: 0xB93, STENCIL_WRITEMASK: 0xB98, STENCIL_BACK_FUNC: 0x8800, STENCIL_BACK_FAIL: 0x8801,
    STENCIL_BACK_PASS_DEPTH_FAIL: 0x8802, STENCIL_BACK_PASS_DEPTH_PASS: 0x8803, STENCIL_BACK_REF: 0x8CA3, STENCIL_BACK_VALUE_MASK: 0x8CA4,
    STENCIL_BACK_WRITEMASK: 0x8CA5, VIEWPORT: 0xBA2, SCISSOR_BOX: 0xC10, COLOR_CLEAR_VALUE: 0xC22, COLOR_WRITEMASK: 0xC23,
    UNPACK_ALIGNMENT: 0xCF5, PACK_ALIGNMENT: 0xD05, MAX_TEXTURE_SIZE: 0xD33, MAX_VIEWPORT_DIMS: 0xD3A, SUBPIXEL_BITS: 0xD50,
    RED_BITS: 0xD52, GREEN_BITS: 0xD53, BLUE_BITS: 0xD54, ALPHA_BITS: 0xD55, DEPTH_BITS: 0xD56, STENCIL_BITS: 0xD57,
    POLYGON_OFFSET_UNITS: 0x2A00, POLYGON_OFFSET_FACTOR: 0x8038, TEXTURE_BINDING_2D: 0x8069, SAMPLE_BUFFERS: 0x80A8, SAMPLES: 0x80A9,
    SAMPLE_COVERAGE_VALUE: 0x80AA, SAMPLE_COVERAGE_INVERT: 0x80AB, COMPRESSED_TEXTURE_FORMATS: 0x86A3,
    DONT_CARE: 0x1100, FASTEST: 0x1101, NICEST: 0x1102, GENERATE_MIPMAP_HINT: 0x8192,
    BYTE: 0x1400, UNSIGNED_BYTE: 0x1401, SHORT: 0x1402, UNSIGNED_SHORT: 0x1403, INT: 0x1404, UNSIGNED_INT: 0x1405, FLOAT: 0x1406,
    DEPTH_COMPONENT: 0x1902, ALPHA: 0x1906, RGB: 0x1907, RGBA: 0x1908, LUMINANCE: 0x1909, LUMINANCE_ALPHA: 0x190A,
    UNSIGNED_SHORT_4_4_4_4: 0x8033, UNSIGNED_SHORT_5_5_5_1: 0x8034, UNSIGNED_SHORT_5_6_5: 0x8363,
    FRAGMENT_SHADER: 0x8B30, VERTEX_SHADER: 0x8B31, MAX_VERTEX_ATTRIBS: 0x8869, MAX_VERTEX_UNIFORM_VECTORS: 0x8DFB,
    MAX_VARYING_VECTORS: 0x8DFC, MAX_COMBINED_TEXTURE_IMAGE_UNITS: 0x8B4D, MAX_VERTEX_TEXTURE_IMAGE_UNITS: 0x8B4C,
    MAX_TEXTURE_IMAGE_UNITS: 0x8872, MAX_FRAGMENT_UNIFORM_VECTORS: 0x8DFD, SHADER_TYPE: 0x8B4F, DELETE_STATUS: 0x8B80,
    LINK_STATUS: 0x8B82, VALIDATE_STATUS: 0x8B83, ATTACHED_SHADERS: 0x8B85, ACTIVE_UNIFORMS: 0x8B86, ACTIVE_ATTRIBUTES: 0x8B89,
    SHADING_LANGUAGE_VERSION: 0x8B8C, CURRENT_PROGRAM: 0x8B8D, NEVER: 0x200, LESS: 0x201, EQUAL: 0x202, LEQUAL: 0x203,
    GREATER: 0x204, NOTEQUAL: 0x205, GEQUAL: 0x206, ALWAYS: 0x207, KEEP: 0x1E00, REPLACE: 0x1E01, INCR: 0x1E02, DECR: 0x1E03,
    INVERT: 0x150A, INCR_WRAP: 0x8507, DECR_WRAP: 0x8508, VENDOR: 0x1F00, RENDERER: 0x1F01, VERSION: 0x1F02,
    NEAREST: 0x2600, LINEAR: 0x2601, NEAREST_MIPMAP_NEAREST: 0x2700, LINEAR_MIPMAP_NEAREST: 0x2701, NEAREST_MIPMAP_LINEAR: 0x2702,
    LINEAR_MIPMAP_LINEAR: 0x2703, TEXTURE_MAG_FILTER: 0x2800, TEXTURE_MIN_FILTER: 0x2801, TEXTURE_WRAP_S: 0x2802, TEXTURE_WRAP_T: 0x2803,
    TEXTURE_2D: 0xDE1, TEXTURE: 0x1702, TEXTURE_CUBE_MAP: 0x8513, TEXTURE_BINDING_CUBE_MAP: 0x8514,
    TEXTURE_CUBE_MAP_POSITIVE_X: 0x8515, TEXTURE_CUBE_MAP_NEGATIVE_X: 0x8516, TEXTURE_CUBE_MAP_POSITIVE_Y: 0x8517,
    TEXTURE_CUBE_MAP_NEGATIVE_Y: 0x8518, TEXTURE_CUBE_MAP_POSITIVE_Z: 0x8519, TEXTURE_CUBE_MAP_NEGATIVE_Z: 0x851A,
    MAX_CUBE_MAP_TEXTURE_SIZE: 0x851C, ACTIVE_TEXTURE: 0x84E0, REPEAT: 0x2901, CLAMP_TO_EDGE: 0x812F, MIRRORED_REPEAT: 0x8370,
    FLOAT_VEC2: 0x8B50, FLOAT_VEC3: 0x8B51, FLOAT_VEC4: 0x8B52, INT_VEC2: 0x8B53, INT_VEC3: 0x8B54, INT_VEC4: 0x8B55, BOOL: 0x8B56,
    BOOL_VEC2: 0x8B57, BOOL_VEC3: 0x8B58, BOOL_VEC4: 0x8B59, FLOAT_MAT2: 0x8B5A, FLOAT_MAT3: 0x8B5B, FLOAT_MAT4: 0x8B5C,
    SAMPLER_2D: 0x8B5E, SAMPLER_CUBE: 0x8B60, VERTEX_ATTRIB_ARRAY_ENABLED: 0x8622, VERTEX_ATTRIB_ARRAY_SIZE: 0x8623,
    VERTEX_ATTRIB_ARRAY_STRIDE: 0x8624, VERTEX_ATTRIB_ARRAY_TYPE: 0x8625, VERTEX_ATTRIB_ARRAY_NORMALIZED: 0x886A,
    VERTEX_ATTRIB_ARRAY_POINTER: 0x8645, VERTEX_ATTRIB_ARRAY_BUFFER_BINDING: 0x889F, IMPLEMENTATION_COLOR_READ_TYPE: 0x8B9A,
    IMPLEMENTATION_COLOR_READ_FORMAT: 0x8B9B, COMPILE_STATUS: 0x8B81, LOW_FLOAT: 0x8DF0, MEDIUM_FLOAT: 0x8DF1, HIGH_FLOAT: 0x8DF2,
    LOW_INT: 0x8DF3, MEDIUM_INT: 0x8DF4, HIGH_INT: 0x8DF5, FRAMEBUFFER: 0x8D40, RENDERBUFFER: 0x8D41, RGBA4: 0x8056, RGB5_A1: 0x8057,
    RGB565: 0x8D62, DEPTH_COMPONENT16: 0x81A5, STENCIL_INDEX8: 0x8D48, DEPTH_STENCIL: 0x84F9, RENDERBUFFER_WIDTH: 0x8D42,
    RENDERBUFFER_HEIGHT: 0x8D43, RENDERBUFFER_INTERNAL_FORMAT: 0x8D44, COLOR_ATTACHMENT0: 0x8CE0, DEPTH_ATTACHMENT: 0x8D00,
    STENCIL_ATTACHMENT: 0x8D20, DEPTH_STENCIL_ATTACHMENT: 0x821A, NONE: 0, FRAMEBUFFER_COMPLETE: 0x8CD5,
    FRAMEBUFFER_INCOMPLETE_ATTACHMENT: 0x8CD6, FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT: 0x8CD7, FRAMEBUFFER_UNSUPPORTED: 0x8CDD,
    FRAMEBUFFER_BINDING: 0x8CA6, RENDERBUFFER_BINDING: 0x8CA7, MAX_RENDERBUFFER_SIZE: 0x84E8, UNPACK_FLIP_Y_WEBGL: 0x9240,
    UNPACK_PREMULTIPLY_ALPHA_WEBGL: 0x9241, CONTEXT_LOST_WEBGL: 0x9242, UNPACK_COLORSPACE_CONVERSION_WEBGL: 0x9243, BROWSER_DEFAULT_WEBGL: 0x9244,
  };
  const GL2_CONSTANTS = {
    RED: 0x1903, RG: 0x8227, R8: 0x8229, RG8: 0x822B, RGB8: 0x8051, RGBA8: 0x8058, SRGB8: 0x8C41, SRGB8_ALPHA8: 0x8C43,
    R16F: 0x822D, RG16F: 0x822F, RGB16F: 0x881B, RGBA16F: 0x881A, R32F: 0x822E, RG32F: 0x8230, RGB32F: 0x8815, RGBA32F: 0x8814,
    HALF_FLOAT: 0x140B, RED_INTEGER: 0x8D94, RG_INTEGER: 0x8228, RGB_INTEGER: 0x8D98, RGBA_INTEGER: 0x8D99,
    DEPTH_COMPONENT24: 0x81A6, DEPTH_COMPONENT32F: 0x8CAC, DEPTH24_STENCIL8: 0x88F0, UNSIGNED_INT_24_8: 0x84FA,
    TEXTURE_3D: 0x806F, TEXTURE_2D_ARRAY: 0x8C1A, TEXTURE_WRAP_R: 0x8072, TEXTURE_MIN_LOD: 0x813A, TEXTURE_MAX_LOD: 0x813B,
    TEXTURE_BASE_LEVEL: 0x813C, TEXTURE_MAX_LEVEL: 0x813D, TEXTURE_COMPARE_MODE: 0x884C, TEXTURE_COMPARE_FUNC: 0x884D,
    COMPARE_REF_TO_TEXTURE: 0x884E, MAX_3D_TEXTURE_SIZE: 0x8073, MAX_ARRAY_TEXTURE_LAYERS: 0x88FF, MAX_SAMPLES: 0x8D57,
    MAX_DRAW_BUFFERS: 0x8824, MAX_COLOR_ATTACHMENTS: 0x8CDF, MAX_UNIFORM_BUFFER_BINDINGS: 0x8A2F, MAX_UNIFORM_BLOCK_SIZE: 0x8A30,
    MAX_VERTEX_UNIFORM_COMPONENTS: 0x8B4A, MAX_FRAGMENT_UNIFORM_COMPONENTS: 0x8B49, MAX_ELEMENT_INDEX: 0x8D6B,
    UNIFORM_BUFFER: 0x8A11, COPY_READ_BUFFER: 0x8F36, COPY_WRITE_BUFFER: 0x8F37, PIXEL_PACK_BUFFER: 0x88EB, PIXEL_UNPACK_BUFFER: 0x88EC,
    TRANSFORM_FEEDBACK_BUFFER: 0x8C8E, VERTEX_ARRAY_BINDING: 0x85B5, READ_FRAMEBUFFER: 0x8CA8, DRAW_FRAMEBUFFER: 0x8CA9,
    DRAW_FRAMEBUFFER_BINDING: 0x8CA6, READ_FRAMEBUFFER_BINDING: 0x8CAA,
    UNSIGNED_INT_VEC2: 0x8DC6, UNSIGNED_INT_VEC3: 0x8DC7, UNSIGNED_INT_VEC4: 0x8DC8, SAMPLER_3D: 0x8B5F, SAMPLER_2D_SHADOW: 0x8B62,
    SAMPLER_2D_ARRAY: 0x8DC1, STATIC_READ: 0x88E5, DYNAMIC_READ: 0x88E9, STREAM_READ: 0x88E1, STATIC_COPY: 0x88E6,
    DYNAMIC_COPY: 0x88EA, STREAM_COPY: 0x88E2, UNPACK_ROW_LENGTH: 0xCF2, UNPACK_SKIP_ROWS: 0xCF3, UNPACK_SKIP_PIXELS: 0xCF4,
    PACK_ROW_LENGTH: 0xD02, UNPACK_IMAGE_HEIGHT: 0x806E, UNPACK_SKIP_IMAGES: 0x806D, COLOR_ATTACHMENT1: 0x8CE1, DRAW_BUFFER0: 0x8825,
    SYNC_GPU_COMMANDS_COMPLETE: 0x9117, ALREADY_SIGNALED: 0x911A, TIMEOUT_EXPIRED: 0x911B, CONDITION_SATISFIED: 0x911C,
    WAIT_FAILED: 0x911D, SYNC_FLUSH_COMMANDS_BIT: 0x1, TIMEOUT_IGNORED: -1, ANY_SAMPLES_PASSED: 0x8C2F,
    QUERY_RESULT: 0x8866, QUERY_RESULT_AVAILABLE: 0x8867, INVALID_INDEX: 0xFFFFFFFF, VERTEX_ATTRIB_ARRAY_DIVISOR: 0x88FE,
    VERTEX_ATTRIB_ARRAY_INTEGER: 0x88FD, UNIFORM_BLOCK_INDEX: 0x8A3A, UNIFORM_OFFSET: 0x8A3B, ACTIVE_UNIFORM_BLOCKS: 0x8A36,
    UNIFORM_BLOCK_DATA_SIZE: 0x8A40, MAX_SERVER_WAIT_TIMEOUT: 0x9111, MAX_TEXTURE_LOD_BIAS: 0x84FD,
    R8UI: 0x8232, R16UI: 0x8234, R32UI: 0x8236, RG8UI: 0x8238, RG16UI: 0x823A, RG32UI: 0x823C, RGB8UI: 0x8D7D,
    RGB16UI: 0x8D77, RGB32UI: 0x8D71, RGBA8UI: 0x8D7C, RGBA16UI: 0x8D76, RGBA32UI: 0x8D70, R8I: 0x8231, R16I: 0x8233,
    R32I: 0x8235, RG8I: 0x8237, RG16I: 0x8239, RG32I: 0x823B, RGB8I: 0x8D8F, RGB16I: 0x8D89, RGB32I: 0x8D83,
    RGBA8I: 0x8D8E, RGBA16I: 0x8D88, RGBA32I: 0x8D82, RGB10_A2: 0x8059, RGB10_A2UI: 0x906F, R11F_G11F_B10F: 0x8C3A,
    RGB9_E5: 0x8C3D, RGBA4: 0x8056, RGB5_A1: 0x8057, R8_SNORM: 0x8F94, RG8_SNORM: 0x8F95, RGB8_SNORM: 0x8F96, RGBA8_SNORM: 0x8F97,
    INT_SAMPLER_2D: 0x8DCA, INT_SAMPLER_3D: 0x8DCB, INT_SAMPLER_CUBE: 0x8DCC, INT_SAMPLER_2D_ARRAY: 0x8DCF,
    UNSIGNED_INT_SAMPLER_2D: 0x8DD2, UNSIGNED_INT_SAMPLER_3D: 0x8DD3, UNSIGNED_INT_SAMPLER_CUBE: 0x8DD4,
    UNSIGNED_INT_SAMPLER_2D_ARRAY: 0x8DD7, SAMPLER_CUBE_SHADOW: 0x8DC5, SAMPLER_2D_ARRAY_SHADOW: 0x8DC4,
    FLOAT_MAT2x3: 0x8B65, FLOAT_MAT2x4: 0x8B66, FLOAT_MAT3x2: 0x8B67, FLOAT_MAT3x4: 0x8B68, FLOAT_MAT4x2: 0x8B69, FLOAT_MAT4x3: 0x8B6A,
  };
  const bytesOf = v => v instanceof ArrayBuffer ? new Uint8Array(v) : ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : null;
  let glNextId = 1;
  class WebGLObject { constructor() { this._id = glNextId++; } }
  class WebGLBuffer extends WebGLObject {}
  class WebGLTexture extends WebGLObject {}
  class WebGLProgram extends WebGLObject {}
  class WebGLShader extends WebGLObject {}
  class WebGLFramebuffer extends WebGLObject {}
  class WebGLRenderbuffer extends WebGLObject {}
  class WebGLVertexArrayObject extends WebGLObject {}
  class WebGLQuery extends WebGLObject {}
  class WebGLSampler extends WebGLObject {}
  class WebGLSync extends WebGLObject {}
  class WebGLTransformFeedback extends WebGLObject {}
  class WebGLUniformLocation { constructor(p, loc) { this._p = p; this._loc = loc; } }
  class WebGLActiveInfo { constructor(name, type, size) { this.name = name; this.type = type; this.size = size; } }
  class WebGLShaderPrecisionFormat { constructor(r, p) { this.rangeMin = r; this.rangeMax = r; this.precision = p; } }
  const numStr = v => { v = +v; return Number.isFinite(v) ? String(v) : '0'; };

  class WebGLRenderingContext {
    constructor(canvas, attrs, v2) {
      this.canvas = canvas;
      this._v2 = !!v2;
      this._attrs = Object.assign({ alpha: true, depth: true, stencil: false, antialias: true, premultipliedAlpha: true,
        preserveDrawingBuffer: false, powerPreference: 'default', failIfMajorPerformanceCaveat: false, desynchronized: false }, attrs || {});
      this._q = []; this._bin = []; this._binLen = 0;
      this._s = { program: null, array: null, vao: null, unit: 0, tex: [], clear: [0, 0, 0, 0], depthClear: 1, viewport: [0, 0, canvas.width, canvas.height],
        scissor: [0, 0, canvas.width, canvas.height], enabled: {}, depthFunc: 0x201, depthMask: true, colorMask: [true, true, true, true],
        blend: [1, 0, 1, 0], blendEq: [0x8006, 0x8006], cullFace: 0x405, frontFace: 0x901, flipY: false, premul: false, align: 4,
        lineWidth: 1, elem: new Map(), fb: null, readFb: null, rb: null };
      this._progInfo = new Map();
      H(OP.GL_QUERY, canvas._id, 'init', canvas.width, canvas.height, this._attrs.alpha === false ? 0 : 1);
    }
    get drawingBufferWidth() { return this.canvas.width; }
    get drawingBufferHeight() { return this.canvas.height; }
    get drawingBufferColorSpace() { return 'srgb'; }
    set drawingBufferColorSpace(v) {}
    _c(...a) {
      if (inAnimationFrame && !graphicsStartupRequested) {
        graphicsStartupRequested = true;
        graphicsStartupActive = H(OP.GL_FRAME_START);
      }
      this._q.push(a.join(FS));
      dirtyContexts.add(this);
      if (this._q.length >= 4096) this._flush();
    }
    _data(v) {
      const b = bytesOf(v);
      if (!b) return [0, 0];
      const off = this._binLen;
      this._bin.push(b.slice());
      this._binLen += b.byteLength;
      return [off, b.byteLength];
    }
    _flush() {
      if (!this._q.length) return;
      const all = new Uint8Array(this._binLen);
      let at = 0;
      for (const b of this._bin) { all.set(b, at); at += b.byteLength; }
      const q = this._q.join('\x1e');
      this._q = []; this._bin = []; this._binLen = 0;
      H(OP.GL, this.canvas._id, q, all.buffer);
    }
    _ask(what, ...a) { this._flush(); return H(OP.GL_QUERY, this.canvas._id, what, ...a.map(String)); }
    _resize(w, h) { this._c('rz', w, h); this._s.viewport = [0, 0, w, h]; }
    getContextAttributes() { return Object.assign({}, this._attrs); }
    isContextLost() { return false; }
    getSupportedExtensions() { return ['OES_element_index_uint', 'OES_standard_derivatives', 'OES_vertex_array_object', 'ANGLE_instanced_arrays', 'OES_texture_float',
      'OES_texture_half_float', 'EXT_blend_minmax', 'WEBGL_lose_context', 'EXT_color_buffer_float', 'EXT_color_buffer_half_float']; }
    getExtension(name) {
      const gl = this;
      switch (String(name)) {
        case 'OES_element_index_uint': case 'OES_texture_float': case 'OES_texture_float_linear': case 'EXT_color_buffer_float':
        case 'EXT_color_buffer_half_float': case 'OES_texture_half_float_linear': case 'EXT_float_blend': return {};
        case 'OES_standard_derivatives': return { FRAGMENT_SHADER_DERIVATIVE_HINT_OES: 0x8B8B };
        case 'OES_texture_half_float': return { HALF_FLOAT_OES: 0x8D61 };
        case 'EXT_blend_minmax': return { MIN_EXT: 0x8007, MAX_EXT: 0x8008 };
        case 'WEBGL_lose_context': return { loseContext() {}, restoreContext() {} };
        case 'ANGLE_instanced_arrays': return { VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE: 0x88FE,
          drawArraysInstancedANGLE: (m, f, c, n) => gl.drawArraysInstanced(m, f, c, n),
          drawElementsInstancedANGLE: (m, c, t, o, n) => gl.drawElementsInstanced(m, c, t, o, n),
          vertexAttribDivisorANGLE: (i, d) => gl.vertexAttribDivisor(i, d) };
        case 'OES_vertex_array_object': return { VERTEX_ARRAY_BINDING_OES: 0x85B5,
          createVertexArrayOES: () => gl.createVertexArray(), deleteVertexArrayOES: v => gl.deleteVertexArray(v),
          bindVertexArrayOES: v => gl.bindVertexArray(v), isVertexArrayOES: v => v instanceof WebGLVertexArrayObject };
        default: return null;
      }
    }
    getShaderPrecisionFormat(shaderType, precisionType) {
      return precisionType >= 0x8DF3 ? new WebGLShaderPrecisionFormat(31, 0) : new WebGLShaderPrecisionFormat(127, 23);
    }
    getParameter(p) {
      const s = this._s, v2 = this._v2;
      switch (p) {
        case 0x1F00: return 'SexOS';
        case 0x1F01: return 'sex-gl';
        case 0x1F02: return v2 ? 'WebGL 2.0 (sex-gl)' : 'WebGL 1.0 (sex-gl)';
        case 0x8B8C: return v2 ? 'WebGL GLSL ES 3.00 (sex-gl)' : 'WebGL GLSL ES 1.0 (sex-gl)';
        case 0xD33: case 0x851C: case 0x84E8: case 0x8073: return 4096;
        case 0x8869: return 16;
        case 0x8872: case 0x8B4C: return 16;
        case 0x8B4D: return 32;
        case 0x8DFC: return 15;
        case 0x8DFB: case 0x8DFD: return 1024;
        case 0x8B4A: case 0x8B49: return 4096;
        case 0x8D57: return 0;
        case 0x8824: case 0x8CDF: return 1;
        case 0x88FF: return 256;
        case 0x8A2F: return 24;
        case 0x8A30: return 16384;
        case 0x84FD: return 2;
        case 0x9111: return 0;
        case 0x8D6B: return 4294967295;
        case 0xD3A: return new Int32Array([4096, 4096]);
        case 0x846E: return new Float32Array([1, 1]);
        case 0x846D: return new Float32Array([1, 256]);
        case 0xBA2: return new Int32Array(s.viewport);
        case 0xC10: return new Int32Array(s.scissor);
        case 0xC22: return new Float32Array(s.clear);
        case 0xB73: return s.depthClear;
        case 0xB74: return s.depthFunc;
        case 0xB72: return s.depthMask;
        case 0xC23: return s.colorMask.slice();
        case 0x8B8D: return s.program;
        case 0x8894: return s.array;
        case 0x8895: return s.elem.get(s.vao) || null;
        case 0x85B5: return s.vao;
        case 0x84E0: return 0x84C0 + s.unit;
        case 0x8069: return (s.tex[s.unit] || {})[0xDE1] || null;
        case 0x8514: return (s.tex[s.unit] || {})[0x8513] || null;
        case 0x8CA6: return s.fb;
        case 0x8CAA: return s.readFb || null;
        case 0x8CA7: return s.rb;
        case 0xB45: return s.cullFace;
        case 0xB46: return s.frontFace;
        case 0xB21: return s.lineWidth;
        case 0xD52: case 0xD53: case 0xD54: case 0xD55: return 8;
        case 0xD56: return 24;
        case 0xD57: return 0;
        case 0xD50: return 4;
        case 0x80A8: case 0x80A9: return 0;
        case 0xCF5: return s.align;
        case 0x9240: return s.flipY;
        case 0x9241: return s.premul;
        case 0x9243: return 0x9244;
        case 0x80C9: return s.blend[0];
        case 0x80C8: return s.blend[1];
        case 0x80CB: return s.blend[2];
        case 0x80CA: return s.blend[3];
        case 0x8009: return s.blendEq[0];
        case 0x883D: return s.blendEq[1];
        case 0x86A3: return new Uint32Array(0);
        case 0x8B9A: return 0x1401;
        case 0x8B9B: return 0x1908;
        default: return (p in s.enabled) ? s.enabled[p] : null;
      }
    }
    getError() { return +this._ask('error'); }
    // State
    enable(cap) { this._s.enabled[cap] = true; this._c('en', cap, 1); }
    disable(cap) { this._s.enabled[cap] = false; this._c('en', cap, 0); }
    isEnabled(cap) { return !!this._s.enabled[cap]; }
    viewport(x, y, w, h) { this._s.viewport = [x | 0, y | 0, w | 0, h | 0]; this._c('vp', x | 0, y | 0, w | 0, h | 0); }
    scissor(x, y, w, h) { this._s.scissor = [x | 0, y | 0, w | 0, h | 0]; this._c('sc', x | 0, y | 0, w | 0, h | 0); }
    clearColor(r, g, b, a) { this._s.clear = [+r, +g, +b, +a]; this._c('cc', numStr(r), numStr(g), numStr(b), numStr(a)); }
    clearDepth(d) { this._s.depthClear = +d; this._c('cd', numStr(d)); }
    clearStencil() {}
    colorMask(r, g, b, a) { this._s.colorMask = [!!r, !!g, !!b, !!a]; this._c('cm', +!!r, +!!g, +!!b, +!!a); }
    depthMask(m) { this._s.depthMask = !!m; this._c('dm', +!!m); }
    depthFunc(f) { this._s.depthFunc = f; this._c('df', f); }
    depthRange(n, f) { this._c('dr', numStr(n), numStr(f)); }
    cullFace(m) { this._s.cullFace = m; this._c('cf', m); }
    frontFace(m) { this._s.frontFace = m; this._c('ff', m); }
    blendFunc(s, d) { this.blendFuncSeparate(s, d, s, d); }
    blendFuncSeparate(sr, dr, sa, da) { this._s.blend = [sr, dr, sa, da]; this._c('bf', sr, dr, sa, da); }
    blendEquation(m) { this.blendEquationSeparate(m, m); }
    blendEquationSeparate(r, a) { this._s.blendEq = [r, a]; this._c('be', r, a); }
    blendColor(r, g, b, a) { this._c('bc', numStr(r), numStr(g), numStr(b), numStr(a)); }
    polygonOffset(f, u) { this._c('po', numStr(f), numStr(u)); }
    pixelStorei(p, v) {
      if (p === 0x9240) this._s.flipY = !!v;
      if (p === 0x9241) this._s.premul = !!v;
      if (p === 0xCF5) this._s.align = v;
      if (p === 0xCF2) this._s.rowLength = v | 0;
      if (p === 0xCF3) this._s.skipRows = v | 0;
      if (p === 0xCF4) this._s.skipPixels = v | 0;
      this._c('ps', p, typeof v === 'boolean' ? +v : v | 0);
    }
    lineWidth(w) { this._s.lineWidth = +w; }
    hint() {} sampleCoverage() {} stencilFunc() {} stencilFuncSeparate() {} stencilMask() {} stencilMaskSeparate() {}
    stencilOp() {} stencilOpSeparate() {}
    clear(mask) { this._c('cl', mask); }
    flush() { this._flush(); }
    finish() { this._flush(); }
    // Buffers
    createBuffer() { return new WebGLBuffer(); }
    deleteBuffer(b) { if (b) this._c('db', b._id); }
    isBuffer(b) { return b instanceof WebGLBuffer; }
    bindBuffer(t, b) {
      if (t === 0x8892) this._s.array = b; else if (t === 0x8893) this._s.elem.set(this._s.vao, b);
      this._c('bb', t, b ? b._id : 0);
    }
    bufferData(t, data, usage, srcOffset, length) {
      if (typeof data === 'number') { this._c('bz', t, data | 0); return; }
      let v = data;
      if (srcOffset !== undefined && ArrayBuffer.isView(v)) v = v.subarray(srcOffset, length ? srcOffset + length : undefined);
      const [o, l] = this._data(v);
      this._c('bd', t, o, l);
    }
    bufferSubData(t, offset, data, srcOffset, length) {
      let v = data;
      if (srcOffset !== undefined && ArrayBuffer.isView(v)) v = v.subarray(srcOffset, length ? srcOffset + length : undefined);
      const [o, l] = this._data(v);
      this._c('bs', t, offset | 0, o, l);
    }
    getBufferParameter() { return 0; }
    // Vertex attributes
    enableVertexAttribArray(i) { this._c('ea', i, 1); }
    disableVertexAttribArray(i) { this._c('ea', i, 0); }
    vertexAttribPointer(i, size, type, norm, stride, offset) { this._c('ap', i, size, type, +!!norm, stride | 0, offset | 0); }
    vertexAttrib1f(i, x) { this._c('va', i, numStr(x), 0, 0, 1); }
    vertexAttrib2f(i, x, y) { this._c('va', i, numStr(x), numStr(y), 0, 1); }
    vertexAttrib3f(i, x, y, z) { this._c('va', i, numStr(x), numStr(y), numStr(z), 1); }
    vertexAttrib4f(i, x, y, z, w) { this._c('va', i, numStr(x), numStr(y), numStr(z), numStr(w)); }
    vertexAttrib1fv(i, v) { this.vertexAttrib1f(i, v[0]); }
    vertexAttrib2fv(i, v) { this.vertexAttrib2f(i, v[0], v[1]); }
    vertexAttrib3fv(i, v) { this.vertexAttrib3f(i, v[0], v[1], v[2]); }
    vertexAttrib4fv(i, v) { this.vertexAttrib4f(i, v[0], v[1], v[2], v[3]); }
    getVertexAttrib() { return null; }
    getVertexAttribOffset() { return 0; }
    // Vertex arrays (WebGL 2, and OES_vertex_array_object)
    createVertexArray() { return new WebGLVertexArrayObject(); }
    deleteVertexArray(v) { if (v) this._c('dva', v._id); }
    bindVertexArray(v) { this._s.vao = v || null; this._c('ba', v ? v._id : 0); }
    isVertexArray(v) { return v instanceof WebGLVertexArrayObject; }
    vertexAttribDivisor(i, d) { this._c('ad', i, d); }
    // Textures
    createTexture() { return new WebGLTexture(); }
    deleteTexture(t) { if (t) this._c('dt', t._id); }
    isTexture(t) { return t instanceof WebGLTexture; }
    activeTexture(u) { this._s.unit = u - 0x84C0; this._c('at', u); }
    bindTexture(t, tex) {
      (this._s.tex[this._s.unit] || (this._s.tex[this._s.unit] = {}))[t] = tex;
      this._c('bt', t, tex ? tex._id : 0);
    }
    _boundTex(target) {
      const t = (target >= 0x8515 && target <= 0x851A) ? 0x8513 : target;
      const tex = (this._s.tex[this._s.unit] || {})[t];
      return tex ? tex._id : 0;
    }
    texParameteri(t, p, v) { this._c('tp', t, p, v); }
    texParameterf(t, p, v) { this._c('tp', t, p, v | 0); }
    getTexParameter() { return null; }
    generateMipmap(t) { this._c('gm', t); }
    _picture(target, src) {
      if (bitmapSources.has(src)) src = bitmapCanvas(src);
      if (src && src.tagName === 'IMG') { this._c('tP', target, this._boundTex(target), src.getAttribute('src') || ''); return true; }
      if (src && src.tagName === 'CANVAS') {
        if (src._ctx instanceof CanvasRenderingContext2D) {
          src._ctx._flush();
          if (H(OP.CANVAS_PIXELS, src._id, 'snapshot') === 'denied')
            throw new DOMException('Canvas pixels are not origin-clean', 'SecurityError');
        }
        this._c('tP', target, this._boundTex(target), 'canvas:' + src._id);
        this._flush();
        return true;
      }
      if (src && typeof src.width === 'number' && src.data && ArrayBuffer.isView(src.data)) {
        const [o, l] = this._data(src.data);
        this._c('ti', target, 0, src.width, src.height, 0x1908, 0x1401, o, l);
        return true;
      }
      return false;
    }
    texImage2D(target, level, ifmt, a, b, c, d, e, f) {
      if (arguments.length === 6) { if (!this._picture(target, c)) this._c('ti', target, level, 0, 0, 0x1908, 0x1401); return; }
      const [w, h, fmt, type, pixels] = [a | 0, b | 0, d, e, f];
      if (pixels && !ArrayBuffer.isView(pixels) && !(pixels instanceof ArrayBuffer)) { this._picture(target, pixels); return; }
      const f2 = fmt === 0x1908 || fmt === 0x1907 ? fmt : (ifmt === 0x1907 || ifmt === 0x8051 ? 0x1907 : fmt);
      if (pixels) { const [o, l] = this._data(pixels); this._c('ti', target, level, w, h, f2, type, o, l); }
      else this._c('ti', target, level, w, h, f2, type);
    }
    texSubImage2D(target, level, x, y, a, b, c, d, e) {
      if (arguments.length === 7) return; // pictures into part of a texture: not yet
      const [w, h, fmt, type, pixels] = [a | 0, b | 0, c, d, e];
      if (!pixels || !(ArrayBuffer.isView(pixels) || pixels instanceof ArrayBuffer)) return;
      const st = this._s;
      if (st.rowLength || st.skipRows || st.skipPixels) {
        // A window into a larger image: copy its rows out tightly packed.
        const comps = { 0x1908: 4, 0x8D99: 4, 0x1907: 3, 0x8D98: 3, 0x8227: 2, 0x8228: 2, 0x190A: 2 }[fmt] || 1;
        const size = { 0x1406: 4, 0x1404: 4, 0x1405: 4, 0x140B: 2, 0x8D61: 2, 0x1402: 2, 0x1403: 2 }[type] || 1;
        const bpp = [0x8363, 0x8033, 0x8034].includes(type) ? 2 : comps * size;
        const src = new Uint8Array(pixels.buffer || pixels, pixels.byteOffset || 0, pixels.byteLength);
        const al = st.align || 4, rowBytes = (st.rowLength || w) * bpp, stride = Math.ceil(rowBytes / al) * al;
        const out = new Uint8Array(w * h * bpp);
        for (let r = 0; r < h; r++) {
          const from = (st.skipRows + r) * stride + st.skipPixels * bpp;
          out.set(src.subarray(from, from + w * bpp), r * w * bpp);
        }
        const saved = st.align;
        if (saved !== 1) this._c('ps', 0xCF5, 1);
        const [o, l] = this._data(out);
        this._c('ts', target, level, x, y, w, h, fmt, type, o, l);
        if (saved !== 1) this._c('ps', 0xCF5, saved);
        return;
      }
      const [o, l] = this._data(pixels);
      this._c('ts', target, level, x, y, w, h, fmt, type, o, l);
    }
    texStorage2D(target, levels, ifmt, w, h) {
      w |= 0; h |= 0;
      const sized = this._sized(ifmt);
      if (target === 0x8513) { for (let f = 0; f < 6; f++) this._c('ti', 0x8515 + f, 0, w, h, sized[0], sized[1]); }
      else this._c('ti', target, 0, w, h, sized[0], sized[1]);
    }
    texImage3D(target, level, ifmt, w, h, depth, border, fmt, type, pixels) {
      if (pixels && !(ArrayBuffer.isView(pixels) || pixels instanceof ArrayBuffer)) return; // pictures: not yet
      const sized = fmt === 0x1908 && type === 0x1401 ? this._sized(ifmt) : [fmt, type];
      if (pixels) { const [o, l] = this._data(pixels); this._c('ti3', target, level, w, h, depth, sized[0], sized[1], o, l); }
      else this._c('ti3', target, level, w, h, depth, sized[0], sized[1]);
    }
    texStorage3D(target, levels, ifmt, w, h, depth) {
      const sized = this._sized(ifmt);
      this._c('ti3', target, 0, w, h, depth, sized[0], sized[1]);
    }
    texSubImage3D(target, level, x, y, z, w, h, d, fmt, type, pixels) {
      if (!pixels || !(ArrayBuffer.isView(pixels) || pixels instanceof ArrayBuffer)) return;
      const [o, l] = this._data(pixels);
      this._c('ts3', target, level, x, y, z, w, h, d, fmt, type, o, l);
    }
    // The client format and type that keep a sized internal format's texels: float and
    // integer formats keep theirs, the rest are RGBA8.
    _sized(ifmt) {
      return {
        0x822E: [0x1903, 0x1406], 0x8230: [0x8227, 0x1406], 0x8815: [0x1907, 0x1406], 0x8814: [0x1908, 0x1406],
        0x822D: [0x1903, 0x140B], 0x822F: [0x8227, 0x140B], 0x881B: [0x1907, 0x140B], 0x881A: [0x1908, 0x140B],
        0x8232: [0x8D94, 0x1401], 0x8234: [0x8D94, 0x1403], 0x8236: [0x8D94, 0x1405], 0x8238: [0x8228, 0x1401],
        0x823A: [0x8228, 0x1403], 0x823C: [0x8228, 0x1405], 0x8D7C: [0x8D99, 0x1401], 0x8D76: [0x8D99, 0x1403],
        0x8D70: [0x8D99, 0x1405], 0x8D71: [0x8D98, 0x1405], 0x8D7D: [0x8D98, 0x1401], 0x8D77: [0x8D98, 0x1403],
        0x8231: [0x8D94, 0x1400], 0x8233: [0x8D94, 0x1402], 0x8235: [0x8D94, 0x1404], 0x8237: [0x8228, 0x1400],
        0x8239: [0x8228, 0x1402], 0x823B: [0x8228, 0x1404], 0x8D8E: [0x8D99, 0x1400], 0x8D88: [0x8D99, 0x1402],
        0x8D82: [0x8D99, 0x1404], 0x8D83: [0x8D98, 0x1404], 0x8D8F: [0x8D98, 0x1400], 0x8D89: [0x8D98, 0x1402],
      }[ifmt] || [0x1908, 0x1401];
    }
    copyTexImage2D() {} copyTexSubImage2D() {} compressedTexImage2D() {} compressedTexSubImage2D() {}
    // Shaders and programs
    createShader(type) { const s = new WebGLShader(); s._type = type; s._src = ''; this._c('cs', s._id, type); return s; }
    shaderSource(s, src) { s._src = String(src); this._ask('source', s._id, s._src); }
    getShaderSource(s) { return s ? s._src : null; }
    compileShader(s) { this._c('co', s._id); s._status = null; }
    getShaderParameter(s, p) {
      if (p === 0x8B4F) return s._type;
      if (p === 0x8B80) return false;
      if (s._status == null) { const r = this._ask('shader', s._id).split('\x1f'); s._status = r[0] === '1'; s._log = r[1] || ''; }
      return p === 0x8B81 ? s._status : null;
    }
    getShaderInfoLog(s) { this.getShaderParameter(s, 0x8B81); return s._log || ''; }
    deleteShader(s) { if (s) this._c('ds', s._id); }
    isShader(s) { return s instanceof WebGLShader; }
    createProgram() { const p = new WebGLProgram(); p._shaders = []; this._c('cp', p._id); return p; }
    attachShader(p, s) { p._shaders.push(s); this._c('as', p._id, s._id); }
    detachShader(p, s) { p._shaders = p._shaders.filter(x => x !== s); }
    getAttachedShaders(p) { return p._shaders.slice(); }
    bindAttribLocation(p, i, name) { this._c('bl', p._id, i, String(name).replace(/[\x1e\x1f]/g, '')); }
    linkProgram(p) { this._c('lp', p._id); p._info = null; p._locs = new Map(); }
    _info(p) {
      if (!p._info) {
        const r = this._ask('program', p._id).split('\x1f');
        p._info = { ok: r[0] === '1', log: r[1] || '', uniforms: +r[2] || 0, attribs: +r[3] || 0, u: null, a: null };
      }
      return p._info;
    }
    getProgramParameter(p, q) {
      const i = this._info(p);
      switch (q) {
        case 0x8B82: return i.ok;
        case 0x8B83: return i.ok;
        case 0x8B80: return false;
        case 0x8B85: return p._shaders.length;
        case 0x8B86: return i.uniforms;
        case 0x8B89: return i.attribs;
        case 0x8A36: return 0;
        default: return null;
      }
    }
    getProgramInfoLog(p) { return this._info(p).log; }
    validateProgram() {}
    useProgram(p) { this._s.program = p || null; this._c('up', p ? p._id : 0); }
    deleteProgram(p) { if (p) this._c('dp', p._id); }
    isProgram(p) { return p instanceof WebGLProgram; }
    getActiveUniform(p, i) {
      const info = this._info(p);
      if (!info.u) info.u = (this._ask('uniforms', p._id) || '').split('\x1e').filter(Boolean).map(r => r.split('\x1f'));
      const r = info.u[i];
      return r ? new WebGLActiveInfo(r[0], +r[1], +r[2]) : null;
    }
    getActiveAttrib(p, i) {
      const info = this._info(p);
      if (!info.a) info.a = (this._ask('attribs', p._id) || '').split('\x1e').filter(Boolean).map(r => r.split('\x1f'));
      const r = info.a[i];
      return r ? new WebGLActiveInfo(r[0], +r[1], +r[2]) : null;
    }
    getAttribLocation(p, name) { return +this._ask('aloc', p._id, name); }
    getUniformLocation(p, name) {
      if (!p._locs) p._locs = new Map();
      if (p._locs.has(name)) return p._locs.get(name);
      const r = this._ask('uloc', p._id, name);
      const loc = r === '' || r == null ? null : new WebGLUniformLocation(p, +r);
      p._locs.set(name, loc);
      return loc;
    }
    getUniform() { return null; }
    getUniformBlockIndex() { return 0xFFFFFFFF; }
    uniformBlockBinding() {} bindBufferBase() {} bindBufferRange() {}
    getActiveUniformBlockParameter() { return null; } getActiveUniformBlockName() { return null; }
    getUniformIndices() { return null; } getActiveUniforms() { return null; }
    _uf(l, vals) { if (!l) return; const [o, n] = this._data(Float32Array.from(vals)); this._c('uf', l._loc, o, n); }
    _ui(l, vals) { if (!l) return; const [o, n] = this._data(Int32Array.from(vals)); this._c('ui', l._loc, o, n); }
    uniform1f(l, x) { this._uf(l, [x]); }
    uniform2f(l, x, y) { this._uf(l, [x, y]); }
    uniform3f(l, x, y, z) { this._uf(l, [x, y, z]); }
    uniform4f(l, x, y, z, w) { this._uf(l, [x, y, z, w]); }
    uniform1i(l, x) { this._ui(l, [x]); }
    uniform2i(l, x, y) { this._ui(l, [x, y]); }
    uniform3i(l, x, y, z) { this._ui(l, [x, y, z]); }
    uniform4i(l, x, y, z, w) { this._ui(l, [x, y, z, w]); }
    uniform1ui(l, x) { this._ui(l, [x]); }
    uniform2ui(l, x, y) { this._ui(l, [x, y]); }
    uniform3ui(l, x, y, z) { this._ui(l, [x, y, z]); }
    uniform4ui(l, x, y, z, w) { this._ui(l, [x, y, z, w]); }
    uniform1fv(l, v) { this._uf(l, v); } uniform2fv(l, v) { this._uf(l, v); } uniform3fv(l, v) { this._uf(l, v); } uniform4fv(l, v) { this._uf(l, v); }
    uniform1iv(l, v) { this._ui(l, v); } uniform2iv(l, v) { this._ui(l, v); } uniform3iv(l, v) { this._ui(l, v); } uniform4iv(l, v) { this._ui(l, v); }
    uniform1uiv(l, v) { this._ui(l, v); } uniform2uiv(l, v) { this._ui(l, v); } uniform3uiv(l, v) { this._ui(l, v); } uniform4uiv(l, v) { this._ui(l, v); }
    _mat(l, t, v, n) {
      if (!l) return;
      if (!t) return this._uf(l, v);
      const out = [];
      for (let m = 0; m + n * n <= v.length; m += n * n) for (let c = 0; c < n; c++) for (let r = 0; r < n; r++) out.push(v[m + r * n + c]);
      this._uf(l, out);
    }
    uniformMatrix2fv(l, t, v) { this._mat(l, t, v, 2); }
    uniformMatrix3fv(l, t, v) { this._mat(l, t, v, 3); }
    uniformMatrix4fv(l, t, v) { this._mat(l, t, v, 4); }
    // Drawing
    drawArrays(mode, first, count) { this._c('da', mode, first | 0, count | 0); }
    drawElements(mode, count, type, offset) { this._c('de', mode, count | 0, type, offset | 0); }
    drawArraysInstanced(mode, first, count, n) { this._c('dai', mode, first | 0, count | 0, n | 0); }
    drawElementsInstanced(mode, count, type, offset, n) { this._c('dei', mode, count | 0, type, offset | 0, n | 0); }
    drawRangeElements(mode, start, end, count, type, offset) { this.drawElements(mode, count, type, offset); }
    drawBuffers() {} readBuffer() {} invalidateFramebuffer() {} clearBufferfv() {} clearBufferiv() {}
    blitFramebuffer(sx0, sy0, sx1, sy1, dx0, dy0, dx1, dy1, mask) {
      if (!(mask & 0x4000)) return;
      const r = this._s.readFb, d = this._s.fb;
      this._c('blt', r ? r._id : 0, d ? d._id : 0, sx0 | 0, sy0 | 0, sx1 | 0, sy1 | 0, dx0 | 0, dy0 | 0, dx1 | 0, dy1 | 0);
    }
    clearBufferuiv() {} clearBufferfi() {}
    readPixels(x, y, w, h, format, type, out) {
      if (!out) return;
      const r = this._s.readFb, d = this._s.fb, other = (r || null) !== (d || null);
      if (other) this._c('fb', r ? r._id : 0);
      this._flush();
      const buf = H(OP.GL_QUERY | 0x10000, this.canvas._id, 'read', String(x | 0), String(y | 0), String(w | 0), String(h | 0));
      if (other) this._c('fb', d ? d._id : 0);
      if (buf instanceof ArrayBuffer) {
        const src = new Uint8Array(buf);
        const dst = bytesOf(out);
        dst.set(src.subarray(0, Math.min(src.length, dst.length)));
      }
    }
    // Framebuffers: draws land in the attached texture (render to texture) or colour
    // renderbuffer; each framebuffer has its own depth buffer.
    createFramebuffer() { return new WebGLFramebuffer(); }
    bindFramebuffer(t, f) {
      f = f || null;
      if (t !== 0x8CA9) this._s.readFb = f;   // READ_FRAMEBUFFER or FRAMEBUFFER
      if (t === 0x8CA8) return;
      if (this._s.fb !== f) { this._s.fb = f; this._c('fb', f ? f._id : 0); }
    }
    deleteFramebuffer(f) {
      if (!f) return;
      if (this._s.fb === f) this._s.fb = null;
      if (this._s.readFb === f) this._s.readFb = null;
      this._c('dfb', f._id);
    }
    isFramebuffer(f) { return f instanceof WebGLFramebuffer; }
    framebufferTexture2D(t, attachment, textarget, tex) { if (t !== 0x8CA8) this._c('ft', attachment, textarget, tex ? tex._id : 0); }
    framebufferTextureLayer() {}
    framebufferRenderbuffer(t, attachment, rt, rb) { if (t !== 0x8CA8) this._c('fr', attachment, rb ? rb._id : 0); }
    checkFramebufferStatus() { return 0x8CD5; }
    getFramebufferAttachmentParameter() { return null; }
    createRenderbuffer() { return new WebGLRenderbuffer(); }
    bindRenderbuffer(t, r) { this._s.rb = r || null; this._c('rb', r ? r._id : 0); }
    deleteRenderbuffer(r) { if (r) this._c('drb', r._id); }
    isRenderbuffer(r) { return r instanceof WebGLRenderbuffer; }
    renderbufferStorage(t, fmt, w, h) { if (this._s.rb) { this._s.rb._w = w; this._s.rb._h = h; } this._c('rs', w | 0, h | 0); }
    renderbufferStorageMultisample(t, samples, fmt, w, h) { this.renderbufferStorage(t, fmt, w, h); }
    getRenderbufferParameter(t, p) { const r = this._s.rb; return !r ? 0 : p === 0x8D42 ? r._w | 0 : p === 0x8D43 ? r._h | 0 : 0; }
    // WebGL 2 odds and ends
    createQuery() { return new WebGLQuery(); } deleteQuery() {} beginQuery() {} endQuery() {} getQueryParameter() { return 0; }
    createSampler() { return new WebGLSampler(); } deleteSampler() {} bindSampler() {} samplerParameteri() {} samplerParameterf() {}
    fenceSync() { return new WebGLSync(); } deleteSync() {} clientWaitSync() { return 0x911A; } waitSync() {} getSyncParameter() { return 0x9119; }
    createTransformFeedback() { return new WebGLTransformFeedback(); } bindTransformFeedback() {} beginTransformFeedback() {}
    endTransformFeedback() {} transformFeedbackVaryings() {} deleteTransformFeedback() {}
    vertexAttribIPointer(i, size, type, stride, offset) { this._c('aip', i, size, type, stride | 0, offset | 0); }
    vertexAttribI4i(i, x, y, z, w) { this.vertexAttrib4f(i, x, y, z, w); } vertexAttribI4ui(i, x, y, z, w) { this.vertexAttrib4f(i, x, y, z, w); }
    getBufferSubData() {} copyBufferSubData() {} getIndexedParameter() { return null; } getInternalformatParameter() { return new Int32Array(0); }
  }
  for (let i = 0; i < 32; i++) GL_CONSTANTS['TEXTURE' + i] = 0x84C0 + i;
  for (const k in GL_CONSTANTS) { WebGLRenderingContext.prototype[k] = GL_CONSTANTS[k]; WebGLRenderingContext[k] = GL_CONSTANTS[k]; }
  class WebGL2RenderingContext extends WebGLRenderingContext {
    constructor(canvas, attrs) { super(canvas, attrs, true); }
  }
  for (const k in GL2_CONSTANTS) { WebGL2RenderingContext.prototype[k] = GL2_CONSTANTS[k]; WebGL2RenderingContext[k] = GL2_CONSTANTS[k]; }
  for (const k in GL_CONSTANTS) WebGL2RenderingContext[k] = GL_CONSTANTS[k];

  // ---- URLs and location ----
  function resolveUrl(h) {
    h = String(h);
    if (/^[a-z][a-z0-9+.-]*:/i.test(h)) return h;
    const base = H(OP.LOCATION) || '';
    const m = /^([a-z]+:\/\/[^/]*)([^?#]*)/i.exec(base);
    if (!m) return h;
    if (h.startsWith('//')) return base.split(':')[0] + ':' + h;
    if (h.startsWith('/')) return m[1] + h;
    if (h.startsWith('#') || h.startsWith('?')) return base.replace(h.startsWith('#') ? /#.*$/ : /[?#].*$/, '') + h;
    return m[1] + m[2].replace(/[^/]*$/, '') + h;
  }
  const location = {
    get href() { return H(OP.LOCATION) || ''; },
    set href(v) { H(OP.NAVIGATE, resolveUrl(v)); },
    assign(v) { H(OP.NAVIGATE, resolveUrl(v)); },
    replace(v) { H(OP.NAVIGATE, resolveUrl(v)); },
    reload() { H(OP.NAVIGATE, this.href); },
    get protocol() { const m = /^([a-z]+:)/i.exec(this.href); return m ? m[1] : ''; },
    get host() { const m = /^[a-z]+:\/\/([^/?#]*)/i.exec(this.href); return m ? m[1] : ''; },
    get hostname() { return this.host.replace(/:\d+$/, ''); },
    get pathname() { const m = /^[a-z]+:\/\/[^/]*([^?#]*)/i.exec(this.href); return (m && m[1]) || '/'; },
    get search() { const m = /\?[^#]*/.exec(this.href); return m ? m[0] : ''; },
    get hash() { const m = /#.*/.exec(this.href); return m ? m[0] : ''; },
    get origin() { const m = /^[a-z]+:\/\/[^/?#]*/i.exec(this.href); return m ? m[0] : 'null'; },
    get ancestorOrigins() { const p = frameInfo().parent; const l = p ? [p] : []; l.item = i => l[i] || null; l.contains = o => l.includes(o); return l; },
    toString() { return this.href; },
  };

  let activeHistoryId = 0, activeHistoryState = null;
  const historyStates = new Map();
  function setHistoryState(action, state, url) {
    if (!H(OP.HISTORY, 'length')) return;
    const copy = structuredClone(state);
    const id = H(OP.HISTORY, action, url == null ? '' : String(url));
    if (!id) throw domError('The address must belong to this origin.', 'SecurityError');
    if (action === 'replace') historyStates.delete(activeHistoryId);
    activeHistoryId = Number(id);
    activeHistoryState = structuredClone(copy);
    historyStates.set(activeHistoryId, copy);
  }
  const history = {
    get length() { return Number(H(OP.HISTORY, 'length')) || 1; },
    get state() { return activeHistoryState; },
    pushState(state, unused, url) { setHistoryState('push', state, url); },
    replaceState(state, unused, url) { setHistoryState('replace', state, url); },
    back() { this.go(-1); },
    forward() { this.go(1); },
    go(delta = 0) { H(OP.HISTORY, 'go', String(delta | 0)); },
  };

  // ---- Timers ----
  let timerSeq = 0;
  const timers = new Map();
  const frames = new Map();
  let inAnimationFrame = false, graphicsStartupRequested = false, graphicsStartupActive = false;
  function addTimer(fn, ms, args, repeat) {
    const id = ++timerSeq;
    ms = Math.max(0, +ms || 0);
    timers.set(id, { fn, args, due: performance.now() + ms, every: repeat ? Math.max(ms, 4) : 0 });
    return id;
  }
  function runTimers(now) {
    // Each timer due now runs once per tick, in due order.
    const due = [...timers.entries()].filter(([, t]) => t.due <= now).sort((a, b) => a[1].due - b[1].due);
    let ran = 0;
    for (const [id, t] of due) {
      if (!timers.has(id)) continue;
      // Yield between callbacks so a busy timer queue cannot hold up the next
      // network poll, frame or audio buffer. Unrun timers retain their due time.
      if (ran && (ran >= 16 || performance.now() - now >= 4)) break;
      ran++;
      if (t.every) t.due = Math.max(t.due + t.every, now); else timers.delete(id);
      try { typeof t.fn === 'function' ? t.fn(...t.args) : (0, eval)(String(t.fn)); } catch (e) { report(e); }
    }
    if (frames.size) {
      // Snapshot handles so callbacks can cancel siblings and queue the next frame.
      for (const id of [...frames.keys()]) {
        if (!frames.has(id)) continue;
        const callback = frames.get(id);
        frames.delete(id);
        inAnimationFrame = true;
        try { callback(now); } catch (e) { report(e); } finally {
          inAnimationFrame = false;
          if (graphicsStartupActive) { H(OP.GL_FRAME_END); graphicsStartupActive = false; }
        }
      }
    }
    runRejectionTasks();
    return nextTimer();
  }
  function nextTimer() {
    let next = -1;
    const now = performance.now();
    for (const t of timers.values()) { const w = Math.max(0, Math.ceil(t.due - now)); if (next < 0 || w < next) next = w; }
    if (rejectionHead) next = 0;
    if (frames.size) next = next < 0 ? 16 : Math.min(next, 16);
    return next;
  }

  // ---- WebGPU ----
  // Render pipelines on the same software renderer as WebGL. Buffers and textures live
  // here and are copied into a canvas's GL context when a pass there uses them; command
  // encoders record passes, and queue.submit replays them as GL commands, with WGSL
  // programs ('gp') and bind group entries ('gb' buffers, 'gx' textures, 'gs' samplers).
  const GPU_BLEND = { zero: 0, one: 1, src: 0x300, 'one-minus-src': 0x301, 'src-alpha': 0x302, 'one-minus-src-alpha': 0x303,
    dst: 0x306, 'one-minus-dst': 0x307, 'dst-alpha': 0x304, 'one-minus-dst-alpha': 0x305, 'src-alpha-saturated': 0x308,
    constant: 0x8001, 'one-minus-constant': 0x8002 };
  const GPU_BLEND_OP = { add: 0x8006, subtract: 0x800A, 'reverse-subtract': 0x800B, min: 0x8007, max: 0x8008 };
  const GPU_COMPARE = { never: 0x200, less: 0x201, equal: 0x202, 'less-equal': 0x203, greater: 0x204, 'not-equal': 0x205,
    'greater-equal': 0x206, always: 0x207 };
  const GPU_TOPOLOGY = { 'point-list': 0, 'line-list': 1, 'line-strip': 3, 'triangle-list': 4, 'triangle-strip': 5 };
  // Vertex formats: components, GL type, normalized.
  const GPU_VERTEX = { float32: [1, 0x1406, 0], float32x2: [2, 0x1406, 0], float32x3: [3, 0x1406, 0], float32x4: [4, 0x1406, 0],
    float16x2: [2, 0x140B, 0], float16x4: [4, 0x140B, 0], unorm8x2: [2, 0x1401, 1], unorm8x4: [4, 0x1401, 1],
    snorm8x2: [2, 0x1400, 1], snorm8x4: [4, 0x1400, 1], uint8x2: [2, 0x1401, 0], uint8x4: [4, 0x1401, 0],
    sint8x2: [2, 0x1400, 0], sint8x4: [4, 0x1400, 0], unorm16x2: [2, 0x1403, 1], unorm16x4: [4, 0x1403, 1],
    snorm16x2: [2, 0x1402, 1], snorm16x4: [4, 0x1402, 1], uint16x2: [2, 0x1403, 0], uint16x4: [4, 0x1403, 0],
    sint16x2: [2, 0x1402, 0], sint16x4: [4, 0x1402, 0], uint32: [1, 0x1405, 0], uint32x2: [2, 0x1405, 0],
    uint32x3: [3, 0x1405, 0], uint32x4: [4, 0x1405, 0], sint32: [1, 0x1404, 0], sint32x2: [2, 0x1404, 0],
    sint32x3: [3, 0x1404, 0], sint32x4: [4, 0x1404, 0] };
  const GPU_FILTER = { nearest: 0x2600, linear: 0x2601 };
  const GPU_WRAP = { repeat: 0x2901, 'clamp-to-edge': 0x812F, 'mirror-repeat': 0x8370 };
  const GPUBufferUsage = { MAP_READ: 1, MAP_WRITE: 2, COPY_SRC: 4, COPY_DST: 8, INDEX: 16, VERTEX: 32, UNIFORM: 64, STORAGE: 128,
    INDIRECT: 256, QUERY_RESOLVE: 512 };
  const GPUTextureUsage = { COPY_SRC: 1, COPY_DST: 2, TEXTURE_BINDING: 4, STORAGE_BINDING: 8, RENDER_ATTACHMENT: 16 };
  const GPUShaderStage = { VERTEX: 1, FRAGMENT: 2, COMPUTE: 4 };
  const GPUMapMode = { READ: 1, WRITE: 2 };
  const GPUColorWrite = { RED: 1, GREEN: 2, BLUE: 4, ALPHA: 8, ALL: 15 };
  const gpuSize = s => Array.isArray(s) || (s && typeof s[Symbol.iterator] === 'function' && !('width' in s))
    ? [...s].concat([1, 1, 1]).slice(0, 3).map(Number) : [+(s.width || 0), +(s.height || 1), +(s.depthOrArrayLayers || 1)];
  const gpuOrigin = o => !o ? [0, 0, 0] : Array.isArray(o) || ArrayBuffer.isView(o)
    ? [...o].concat([0, 0, 0]).slice(0, 3).map(Number) : [+(o.x || 0), +(o.y || 0), +(o.z || 0)];
  const gpuColor = c => Array.isArray(c) ? [c[0] || 0, c[1] || 0, c[2] || 0, c[3] === undefined ? 1 : c[3]]
    : [+(c && c.r) || 0, +(c && c.g) || 0, +(c && c.b) || 0, c && c.a !== undefined ? +c.a : 1];

  class GPUObjectBase { constructor(d) { this.label = (d && d.label) || ''; this._id = glNextId++; } }
  class GPUBuffer extends GPUObjectBase {
    constructor(d) {
      super(d);
      this.size = Math.max(0, +d.size || 0); this.usage = d.usage | 0;
      this._bytes = new Uint8Array((this.size + 3) & ~3); this._ver = 1; this._in = new Map();
      this.mapState = d.mappedAtCreation ? 'mapped' : 'unmapped';
    }
    getMappedRange(offset = 0, size) {
      const end = size === undefined ? this.size : offset + size;
      // A copy of the range; unmap writes it back.
      const ab = new ArrayBuffer(end - offset);
      new Uint8Array(ab).set(this._bytes.subarray(offset, end));
      (this._maps || (this._maps = [])).push([ab, offset]);
      return ab;
    }
    unmap() {
      for (const [ab, off] of this._maps || []) this._bytes.set(new Uint8Array(ab), off);
      this._maps = null; this._ver++; this.mapState = 'unmapped';
    }
    mapAsync() { this.mapState = 'mapped'; return Promise.resolve(); }
    destroy() {}
    _upload(gl) {
      if (this._in.get(gl) === this._ver) return;
      this._in.set(gl, this._ver);
      const [o, l] = gl._data(this._bytes);
      gl._c('bb', 0x8892, this._id); gl._c('bd', 0x8892, o, l);
    }
  }
  // Bytes per texel, GL component format and component type.
  const gpuTextureFormats = {
    r8unorm: [1,0x1903,0x1401], rg8unorm: [2,0x8227,0x1401],
    r16float: [2,0x1903,0x140b], rg16float: [4,0x8227,0x140b], rgba16float: [8,0x1908,0x140b],
    r32float: [4,0x1903,0x1406], rg32float: [8,0x8227,0x1406], rgba32float: [16,0x1908,0x1406]
  };
  class GPUTexture extends GPUObjectBase {
    constructor(d, canvasCtx) {
      super(d);
      [this.width, this.height, this.depthOrArrayLayers] = gpuSize(d.size || [1, 1, 1]);
      this.format = d.format || 'rgba8unorm'; this.usage = d.usage | 0; this.dimension = d.dimension || '2d';
      this.mipLevelCount = d.mipLevelCount || 1; this.sampleCount = d.sampleCount || 1;
      this._target = this.dimension === '3d' ? 0x806f : this.depthOrArrayLayers > 1 ? 0x8c1a : 0x0de1;
      this._layout = gpuTextureFormats[this.format] || [4,0x1908,0x1401];
      this._levels = new Map();
      this._canvas = canvasCtx || null; this._pic = null; this._ver = 1; this._in = new Map();
    }
    createView(d) { return new GPUTextureView(this, d); }
    destroy() {
      if (this._renderTarget) this._renderTarget.gl.deleteFramebuffer(this._renderTarget.fb);
      this._renderTarget = null;
      for (const gl of this._in.keys()) gl.deleteTexture(this);
      this._in.clear();
      this._levels.clear();
      this._pic = null;
    }
    _bindTarget(gl, view) {
      this._upload(gl, 0);
      const mip = view.baseMipLevel || 0, layer = view.baseArrayLayer || 0;
      if (!this._renderTarget) this._renderTarget = {gl, fb:gl.createFramebuffer(), levels:new Set([0, ...this._levels.keys()])};
      const r = this._renderTarget;
      if (!r.levels.has(mip) && !this._levels.has(mip)) {
        const w = Math.max(1, this.width >> mip), h = Math.max(1, this.height >> mip);
        const [,fmt,ty] = this._layout;
        if (this._target === 0x0de1) gl._c('ti', this._target, mip, w, h, fmt, ty);
        else gl._c('ti3', this._target, mip, w, h, this.depthOrArrayLayers, fmt, ty);
      }
      r.levels.add(mip);
      gl.bindFramebuffer(0x8D40, r.fb);
      if (r.mip !== mip || r.layer !== layer) {
        gl._c('ft', 0x8CE0, this._target, this._id, 1, layer, mip);
        r.mip = mip; r.layer = layer;
      }
    }
    _upload(gl, unit) {
      gl._c('at', 0x84C0 + unit); gl._c('bt', this._target, this._id);
      if (this._in.get(gl) === this._ver) return;
      this._in.set(gl, this._ver);
      const rendered = this._renderTarget;
      if (rendered && rendered.version === this._ver && rendered.gl !== gl) {
        rendered.gl._flush();
        gl._ask('share-texture', rendered.gl.canvas._id, this._id);
        return;
      }
      if (this._pic) { gl._c('ps', 0x9240, this._pic[1] ? 1 : 0); gl._c('ps', 0x9241, 0); gl._c('tP', 0xDE1, this._id, this._pic[0]); gl._c('ps', 0x9240, 0); return; }
      gl._c('ps', 0xCF5, 1);
      const [,fmt,ty] = this._layout;
      const levels = [...new Set([0, ...this._levels.keys()])].sort((a,b) => a-b);
      for (const level of levels) {
        const pixels = this._levels.get(level);
        const w = Math.max(1,this.width >> level), h = Math.max(1,this.height >> level);
        const data = pixels ? gl._data(pixels) : [];
        if (this._target === 0x0de1) gl._c('ti',this._target,level,w,h,fmt,ty,...data);
        else {
          const depth = this.dimension === '3d' ? Math.max(1,this.depthOrArrayLayers >> level) : this.depthOrArrayLayers;
          gl._c('ti3',this._target,level,w,h,depth,fmt,ty,...data);
        }
      }
    }
  }
  class GPUTextureView extends GPUObjectBase { constructor(t, d) { super(d); this.texture = t; this.baseMipLevel = d?.baseMipLevel || 0; this.baseArrayLayer = d?.baseArrayLayer || 0; } }
  class GPUSampler extends GPUObjectBase {
    constructor(d) {
      super(d); d = d || {};
      this._f = [GPU_FILTER[d.minFilter] || 0x2600, GPU_FILTER[d.magFilter] || 0x2600,
        GPU_WRAP[d.addressModeU] || 0x812F, GPU_WRAP[d.addressModeV] || 0x812F];
    }
  }
  class GPUShaderModule extends GPUObjectBase {
    constructor(d) { super(d); this._code = String(d.code || ''); }
    getCompilationInfo() { return Promise.resolve({ messages: [] }); }
  }
  class GPUBindGroupLayout extends GPUObjectBase {}
  class GPUPipelineLayout extends GPUObjectBase {}
  class GPUBindGroup extends GPUObjectBase { constructor(d) { super(d); this._entries = d.entries || []; } }
  class GPUQuerySet extends GPUObjectBase { destroy() {} }
  class GPURenderPipeline extends GPUObjectBase {
    constructor(d) {
      super(d);
      // Three.js reuses its descriptor immediately after creation. Commands
      // own copies of their input dictionaries and retain the GPU resources.
      const vertex = { ...d.vertex, buffers: Array.from(d.vertex.buffers || [], buffer => buffer && ({
        ...buffer, attributes: Array.from(buffer.attributes || [], attr => ({...attr}))
      })) };
      const fragment = d.fragment && { ...d.fragment, targets: Array.from(d.fragment.targets || [], t => t && ({
        ...t, blend: t.blend && {color:{...t.blend.color}, alpha:{...t.blend.alpha}}
      })) };
      this._d = {vertex, fragment, primitive:{...d.primitive},
        depthStencil:d.depthStencil && {...d.depthStencil}};
      this._in = new Set();
      this._vs = d.vertex.module._code;
      this._fs = d.fragment ? d.fragment.module._code : this._vs;
    }
    getBindGroupLayout() { return new GPUBindGroupLayout(); }
    _program(gl) {
      if (this._in.has(gl)) return;
      this._in.add(gl);
      const enc = new TextEncoderLite();
      const [vo, vl] = gl._data(enc.encode(this._vs));
      const [fo, fl] = this._fs === this._vs ? [vo, vl] : gl._data(enc.encode(this._fs));
      gl._c('gp', this._id, vo, vl, this._d.vertex.entryPoint || '', fo, fl, (this._d.fragment && this._d.fragment.entryPoint) || '');
      const st = gl._ask('program', this._id).split('\x1f');
      if (st[0] !== '1') console.error('WebGPU pipeline:', st[1]);
    }
  }
  // UTF-8 for shader text (QuickJS has no TextEncoder).
  class TextEncoderLite {
    encode(s) {
      const out = [];
      for (const ch of String(s)) {
        let c = ch.codePointAt(0);
        if (c < 0x80) out.push(c);
        else if (c < 0x800) out.push(0xC0 | c >> 6, 0x80 | c & 63);
        else if (c < 0x10000) out.push(0xE0 | c >> 12, 0x80 | c >> 6 & 63, 0x80 | c & 63);
        else out.push(0xF0 | c >> 18, 0x80 | c >> 12 & 63, 0x80 | c >> 6 & 63, 0x80 | c & 63);
      }
      return new Uint8Array(out);
    }
  }

  class GPURenderCommands extends GPUObjectBase {
    constructor(d) { super(d); this._cmds = []; }
    setPipeline(p) { this._cmds.push(['pipe', p]); }
    setVertexBuffer(slot, buf, offset = 0, size) { this._cmds.push(['vb', slot, buf, offset]); }
    setIndexBuffer(buf, format, offset = 0) { this._cmds.push(['ib', buf, format, offset]); }
    setBindGroup(i, g) { this._cmds.push(['bg', i, g]); }
    draw(n, inst = 1, first = 0) { this._cmds.push(['draw', n, inst, first]); }
    drawIndexed(n, inst = 1, first = 0, base = 0) { this._cmds.push(['drawi', n, inst, first, base]); }
    pushDebugGroup() {} popDebugGroup() {} insertDebugMarker() {}
  }
  class GPURenderBundle extends GPUObjectBase {}
  class GPURenderBundleEncoder extends GPURenderCommands {
    finish(d) {
      const bundle = new GPURenderBundle(d);
      bundle._cmds = this._cmds;
      this._cmds = null;
      return bundle;
    }
  }
  class GPURenderPassEncoder extends GPURenderCommands {
    constructor(enc, d) {
      super(d);
      const colorAttachments = Array.from(d.colorAttachments || [], a => a && ({
        ...a, clearValue:gpuColor(a.clearValue || a.clearColor)
      }));
      enc._passes.push({d:{colorAttachments, depthStencilAttachment:d.depthStencilAttachment && {...d.depthStencilAttachment}}, cmds:this._cmds});
    }
    executeBundles(bundles) {
      for (const bundle of bundles) {
        this._cmds.push(['resetBindings']);
        for (const command of bundle._cmds) this._cmds.push(command);
      }
      this._cmds.push(['resetBindings']);
    }
    setViewport(x, y, w, h, mn, mx) { this._cmds.push(['vp', x, y, w, h, mn, mx]); }
    setScissorRect(x, y, w, h) { this._cmds.push(['sc', x, y, w, h]); }
    setBlendConstant(c) { this._cmds.push(['bc', gpuColor(c)]); }
    setStencilReference() {}
    end() {}
  }
  class GPUCommandBuffer extends GPUObjectBase {}
  class GPUCommandEncoder extends GPUObjectBase {
    constructor(d) { super(d); this._passes = []; }
    beginRenderPass(d) { return new GPURenderPassEncoder(this, d); }
    beginComputePass() { return { setPipeline() {}, setBindGroup() {}, dispatchWorkgroups() {}, end() {} }; }
    copyBufferToBuffer(src, so, dst, doff, size) { this._passes.push({ copy: () => { dst._bytes.set(src._bytes.subarray(so, so + size), doff); dst._ver++; } }); }
    copyTextureToTexture() {} copyBufferToTexture() {} copyTextureToBuffer() {} clearBuffer() {} resolveQuerySet() {}
    pushDebugGroup() {} popDebugGroup() {} insertDebugMarker() {}
    finish() { const b = new GPUCommandBuffer(); b._passes = this._passes; return b; }
  }

  function gpuRunPass(pass, queue) {
    const d = pass.d;
    const ca = d.colorAttachments && d.colorAttachments[0];
    const tex = ca && ca.view && (ca.view.texture || ca.view);
    const cc = tex && tex._canvas;
    if (!tex) return;
    const view = ca.view;
    const mip = view.baseMipLevel || 0, layer = view.baseArrayLayer || 0;
    if (!cc && (tex.dimension !== '2d' || mip < 0 || mip >= tex.mipLevelCount || mip > 15 ||
        layer < 0 || layer >= tex.depthOrArrayLayers)) return;
    const gl = cc ? cc._gl : queue._renderContext();
    if (!gl) return;
    const W = Math.max(1, tex.width >> mip), H = Math.max(1, tex.height >> mip);
    if (!cc) tex._bindTarget(gl, view);
    gl._c('vp', 0, 0, W, H); gl._c('dr', 0, 1); gl._c('en', 0xC11, 0); gl._c('cm', 1, 1, 1, 1); gl._c('dm', 1);
    let mask = 0;
    if (ca.loadOp === 'clear') { gl._c('cc', ...gpuColor(ca.clearValue || ca.clearColor).map(numStr)); mask |= 0x4000; }
    const ds = d.depthStencilAttachment;
    if (ds && ds.depthLoadOp === 'clear') { gl._c('cd', numStr(ds.depthClearValue === undefined ? 1 : ds.depthClearValue)); mask |= 0x100; }
    if (mask) gl._c('cl', mask);
    let pipe = null, index = null;
    const vbs = [], groups = [];
    const apply = () => {
      const p = pipe._d;
      pipe._program(gl);
      gl._c('up', pipe._id);
      // Vertex buffers.
      (p.vertex.buffers || []).forEach((layout, slot) => {
        const vb = vbs[slot];
        if (!layout || !vb) return;
        vb[0]._upload(gl);
        gl._c('bb', 0x8892, vb[0]._id);
        for (const at of layout.attributes || []) {
          const f = GPU_VERTEX[at.format] || GPU_VERTEX.float32x4;
          gl._c('ea', at.shaderLocation, 1);
          const off = (vb[1] | 0) + (at.offset | 0);
          // uint/sint formats reach the shader as integers.
          if (f[1] !== 0x1406 && f[1] !== 0x140B && !f[2]) gl._c('aip', at.shaderLocation, f[0], f[1], layout.arrayStride | 0, off);
          else gl._c('ap', at.shaderLocation, f[0], f[1], f[2], layout.arrayStride | 0, off);
        }
      });
      // Fixed state.
      const prim = p.primitive || {};
      gl._c('en', 0xB44, prim.cullMode === 'front' || prim.cullMode === 'back' ? 1 : 0);
      if (prim.cullMode === 'front') gl._c('cf', 0x404); else if (prim.cullMode === 'back') gl._c('cf', 0x405);
      gl._c('ff', prim.frontFace === 'cw' ? 0x900 : 0x901);
      const dss = p.depthStencil;
      gl._c('en', 0xB71, dss ? 1 : 0);
      if (dss) { gl._c('df', GPU_COMPARE[dss.depthCompare] || 0x207); gl._c('dm', dss.depthWriteEnabled ? 1 : 0); }
      const tg = p.fragment && p.fragment.targets && p.fragment.targets[0];
      const b = tg && tg.blend;
      gl._c('en', 0xBE2, b ? 1 : 0);
      if (b) {
        const c = b.color || {}, a = b.alpha || {};
        gl._c('bf', GPU_BLEND[c.srcFactor] ?? 1, GPU_BLEND[c.dstFactor] ?? 0, GPU_BLEND[a.srcFactor] ?? 1, GPU_BLEND[a.dstFactor] ?? 0);
        gl._c('be', GPU_BLEND_OP[c.operation] || 0x8006, GPU_BLEND_OP[a.operation] || 0x8006);
      }
      const wm = tg && tg.writeMask !== undefined ? tg.writeMask : 15;
      gl._c('cm', wm & 1 ? 1 : 0, wm & 2 ? 1 : 0, wm & 4 ? 1 : 0, wm & 8 ? 1 : 0);
      // Bind groups: buffers and textures, then samplers (they set their textures' filters).
      let unit = 0;
      const samplers = [];
      groups.forEach((g, gi) => {
        if (!g) return;
        for (const e of g._entries) {
          const r = e.resource;
          if (r instanceof GPUSampler) { samplers.push([gi, e.binding, r]); continue; }
          const t = r instanceof GPUTextureView ? r.texture : r instanceof GPUTexture ? r : null;
          if (t) { t._upload(gl, unit); gl._c('gx', pipe._id, gi, e.binding, unit); unit++; continue; }
          const buf = r && (r.buffer || r);
          if (buf instanceof GPUBuffer) {
            buf._upload(gl);
            const off = r.offset | 0;
            gl._c('gb', pipe._id, gi, e.binding, buf._id, off, r.size === undefined ? buf.size - off : r.size | 0);
          }
        }
      });
      for (const [gi, bi, s] of samplers) gl._c('gs', pipe._id, gi, bi, ...s._f);
    };
    for (const c of pass.cmds) {
      switch (c[0]) {
        case 'resetBindings':
          pipe = null; index = null; vbs.length = 0; groups.length = 0; break;
        case 'pipe': pipe = c[1]; break;
        case 'vb': vbs[c[1]] = [c[2], c[3]]; break;
        case 'ib': index = [c[1], c[2], c[3]]; break;
        case 'bg': groups[c[1]] = c[2]; break;
        case 'vp': gl._c('vp', c[1] | 0, (H - c[2] - c[4]) | 0, c[3] | 0, c[4] | 0); gl._c('dr', numStr(c[5] || 0), numStr(c[6] === undefined ? 1 : c[6])); break;
        case 'sc': gl._c('en', 0xC11, 1); gl._c('sc', c[1] | 0, (H - c[2] - c[4]) | 0, c[3] | 0, c[4] | 0); break;
        case 'bc': gl._c('bc', ...c[1].map(numStr)); break;
        case 'draw': {
          if (!pipe) break;
          apply();
          const mode = GPU_TOPOLOGY[(pipe._d.primitive || {}).topology] ?? 4;
          for (let i = 0; i < c[2]; i++) gl._c('da', mode, c[3] | 0, c[1] | 0);
          break;
        }
        case 'drawi': {
          if (!pipe || !index) break;
          apply();
          const [buf, fmt, off] = index;
          buf._upload(gl);
          gl._c('bb', 0x8893, buf._id);
          const size = fmt === 'uint32' ? 4 : 2;
          const mode = GPU_TOPOLOGY[(pipe._d.primitive || {}).topology] ?? 4;
          for (let i = 0; i < c[2]; i++) gl._c('de', mode, c[1] | 0, size === 4 ? 0x1405 : 0x1403, (off | 0) + (c[3] | 0) * size);
          break;
        }
      }
    }
    if (!cc) {
      gl.bindFramebuffer(0x8D40, null);
      tex._renderTarget.version = ++tex._ver;
      tex._in.set(gl, tex._ver);
    }
  }

  class GPUQueue extends GPUObjectBase {
    _renderContext() {
      if (!this._gl) {
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 1;
        this._gl = new WebGLRenderingContext(canvas);
      }
      return this._gl;
    }
    submit(buffers) {
      for (const b of buffers || []) for (const p of b._passes || []) { if (p.copy) p.copy(); else gpuRunPass(p, this); }
    }
    writeBuffer(buf, offset, data, dataOffset = 0, size) {
      const src = bytesOf(data);
      if (!src) return;
      const el = ArrayBuffer.isView(data) && data.BYTES_PER_ELEMENT ? data.BYTES_PER_ELEMENT : 1;
      const from = dataOffset * el, len = size === undefined ? src.byteLength - from : size * el;
      buf._bytes.set(src.subarray(from, from + len), offset);
      buf._ver++;
    }
    writeTexture(dst, data, layout, size) {
      const t = dst.texture, src = bytesOf(data);
      if (!t || !src) return;
      const [w,h,depth] = gpuSize(size), [ox,oy,oz] = gpuOrigin(dst.origin);
      const level = dst.mipLevel || 0;
      if (!Number.isInteger(level) || level < 0 || level >= t.mipLevelCount || level > 15) return;
      const tw = Math.max(1,t.width >> level), th = Math.max(1,t.height >> level);
      const td = t.dimension === '3d' ? Math.max(1,t.depthOrArrayLayers >> level) : t.depthOrArrayLayers;
      const bpp = t._layout[0], row = w*bpp;
      const stride = layout?.bytesPerRow ?? row, rows = layout?.rowsPerImage ?? h, start = layout?.offset ?? 0;
      if (![w,h,depth,ox,oy,oz,stride,rows,start].every(Number.isSafeInteger) ||
          w <= 0 || h <= 0 || depth <= 0 || ox < 0 || oy < 0 || oz < 0 ||
          ox+w > tw || oy+h > th || oz+depth > td || stride < row || rows < h || start < 0 ||
          start + ((depth-1)*rows + h-1)*stride + row > src.length || tw*th*td*bpp > (256 << 20)) return;
      let pixels = t._levels.get(level);
      if (!pixels) { pixels = new Uint8Array(tw*th*td*bpp); t._levels.set(level,pixels); }
      const bgra = t.format.startsWith('bgra');
      for (let z = 0; z < depth; z++) {
        const from = start + z*rows*stride, to = (((oz+z)*th+oy)*tw+ox)*bpp;
        if (!bgra && w === tw && stride === row) {
          pixels.set(src.subarray(from,from+h*row),to);
          continue;
        }
        for (let y = 0; y < h; y++) {
          const a = from+y*stride, d = to+y*tw*bpp;
          pixels.set(src.subarray(a,a+row),d);
          if (bgra) for (let x = d; x < d+row; x+=4) {
            const b = pixels[x]; pixels[x] = pixels[x+2]; pixels[x+2] = b;
          }
        }
      }
      t._pic = null; t._ver++;
      if (t._renderTarget && t._renderTarget.version === t._ver - 1) {
        // Preserve texels produced by the pass outside the write rectangle.
        const gl = t._renderTarget.gl, [,fmt,ty] = t._layout;
        gl._c('at', 0x84C0); gl._c('bt', t._target, t._id);
        gl._c('ps', 0xCF5, 1);
        const array = t._target !== 0x0de1;
        if (!t._renderTarget.levels.has(level)) {
          const data = gl._data(pixels);
          if (array) gl._c('ti3', t._target, level, tw, th, td, fmt, ty, ...data);
          else gl._c('ti', t._target, level, tw, th, fmt, ty, ...data);
          t._renderTarget.levels.add(level);
        } else {
          const patch = new Uint8Array(row*h*depth);
          for (let z = 0; z < depth; z++) for (let y = 0; y < h; y++) {
            const start = (((oz+z)*th+oy+y)*tw+ox)*bpp;
            patch.set(pixels.subarray(start,start+row),(z*h+y)*row);
          }
          const data = gl._data(patch);
          if (array) gl._c('ts3', t._target, level, ox, oy, oz, w, h, depth, fmt, ty, ...data);
          else gl._c('ts', t._target, level, ox, oy, w, h, fmt, ty, ...data);
        }
        t._renderTarget.version = t._ver;
        t._in.set(gl, t._ver);
      }
    }
    copyExternalImageToTexture(src, dst) {
      let s = src.source || src;
      const t = dst.texture;
      if (!t || !s) return;
      if (bitmapSources.has(s)) s = bitmapCanvas(s);
      const addr = s.tagName === 'IMG' ? s.getAttribute('src') || '' : s.tagName === 'CANVAS' ? 'canvas:' + s._id : null;
      if (addr === null) return;
      t._pic = [addr, !!src.flipY]; t._ver++;
    }
    onSubmittedWorkDone() { return Promise.resolve(); }
  }

  const GPU_LIMITS = { maxTextureDimension1D: 4096, maxTextureDimension2D: 4096, maxTextureDimension3D: 256, maxTextureArrayLayers: 256,
    maxBindGroups: 4, maxBindingsPerBindGroup: 640, maxDynamicUniformBuffersPerPipelineLayout: 8, maxDynamicStorageBuffersPerPipelineLayout: 4,
    maxSampledTexturesPerShaderStage: 16, maxSamplersPerShaderStage: 16, maxStorageBuffersPerShaderStage: 8,
    maxStorageTexturesPerShaderStage: 4, maxUniformBuffersPerShaderStage: 12, maxUniformBufferBindingSize: 65536,
    maxStorageBufferBindingSize: 134217728, minUniformBufferOffsetAlignment: 256, minStorageBufferOffsetAlignment: 256,
    maxVertexBuffers: 8, maxBufferSize: 268435456, maxVertexAttributes: 16, maxVertexBufferArrayStride: 2048,
    maxInterStageShaderVariables: 16, maxColorAttachments: 8, maxColorAttachmentBytesPerSample: 32,
    maxComputeWorkgroupStorageSize: 16384, maxComputeInvocationsPerWorkgroup: 256, maxComputeWorkgroupSizeX: 256,
    maxComputeWorkgroupSizeY: 256, maxComputeWorkgroupSizeZ: 64, maxComputeWorkgroupsPerDimension: 65535 };
  class GPUDevice extends EventTarget {
    constructor(adapter) {
      super();
      this.adapter = adapter; this.features = new Set(); this.limits = Object.assign({}, GPU_LIMITS);
      this.queue = new GPUQueue(); this.lost = new Promise(() => {}); this.label = '';
    }
    createBuffer(d) { return new GPUBuffer(d); }
    createTexture(d) { return new GPUTexture(d); }
    createSampler(d) { return new GPUSampler(d); }
    createShaderModule(d) { return new GPUShaderModule(d); }
    createBindGroupLayout(d) { return new GPUBindGroupLayout(d); }
    createPipelineLayout(d) { return new GPUPipelineLayout(d); }
    createBindGroup(d) { return new GPUBindGroup(d); }
    createRenderPipeline(d) { return new GPURenderPipeline(d); }
    createRenderPipelineAsync(d) { return Promise.resolve(new GPURenderPipeline(d)); }
    createComputePipeline(d) { return { label: '', getBindGroupLayout: () => new GPUBindGroupLayout() }; }
    createComputePipelineAsync(d) { return Promise.resolve(this.createComputePipeline(d)); }
    createRenderBundleEncoder(d) { return new GPURenderBundleEncoder(d); }
    createCommandEncoder(d) { return new GPUCommandEncoder(d); }
    createQuerySet(d) { return new GPUQuerySet(d); }
    pushErrorScope() {}
    popErrorScope() { return Promise.resolve(null); }
    destroy() {}
  }
  class GPUAdapter {
    constructor() {
      this.features = new Set(); this.limits = Object.assign({}, GPU_LIMITS); this.isFallbackAdapter = true;
      this.info = { vendor: 'SexOS', architecture: 'sex-gl', device: 'software', description: 'SexOS software renderer' };
    }
    requestDevice() { return Promise.resolve(new GPUDevice(this)); }
    requestAdapterInfo() { return Promise.resolve(this.info); }
  }
  class GPU {
    constructor() { this.wgslLanguageFeatures = new Set(); }
    requestAdapter() { return Promise.resolve(new GPUAdapter()); }
    getPreferredCanvasFormat() { return 'bgra8unorm'; }
  }
  class GPUCanvasContext {
    constructor(canvas) { this.canvas = canvas; this._gl = null; this._cfg = null; this._tex = null; }
    configure(cfg) {
      this._cfg = cfg;
      if (!this._gl) this._gl = new WebGLRenderingContext(this.canvas, { alpha: cfg.alphaMode === 'premultiplied', depth: true });
      if (!cfg.device.queue._gl) cfg.device.queue._gl = this._gl;
    }
    unconfigure() { this._cfg = null; }
    getConfiguration() { return this._cfg; }
    getCurrentTexture() {
      const c = this.canvas;
      if (!this._tex || this._tex.width !== c.width || this._tex.height !== c.height) {
        this._tex = new GPUTexture({ size: [c.width, c.height], format: (this._cfg && this._cfg.format) || 'bgra8unorm', usage: 16 }, this);
      }
      return this._tex;
    }
    _resize(w, h) { if (this._gl) this._gl._resize(w, h); }
  }

  // Storage: `sessionStorage` lives as long as the page; `localStorage` is the
  // browser's, per origin, kept in Files (op STORAGE) when the page has an origin.
  class Storage {
    getItem(k) { return this._get(String(k)); }
    setItem(k, v) { this._set(String(k), String(v)); }
    removeItem(k) { this._remove(String(k)); }
    clear() { this._clear(); }
    key(i) { return this._key(i >>> 0); }
    get length() { return this._len(); }
  }
  // The proxy reports stored keys as its own; the helpers stay hidden (configurable,
  // so the proxy may leave them out).
  const hidden = o => { const d = {}; for (const k of Object.keys(o)) d[k] = { value: o[k], configurable: true }; return d; };
  const storageProxy = (impl) => new Proxy(impl, {
    get(t, p, r) { if (typeof p === 'symbol' || p in t) return Reflect.get(t, p, r); return t.getItem(p); },
    set(t, p, v) { if (typeof p === 'symbol' || p in t) return Reflect.set(t, p, v); t.setItem(p, v); return true; },
    has(t, p) { return typeof p === 'symbol' || p in t ? Reflect.has(t, p) : t.getItem(p) !== null; },
    deleteProperty(t, p) { if (typeof p !== 'symbol' && !(p in t)) t.removeItem(p); return true; },
    ownKeys(t) { const out = []; for (let i = 0; i < t.length; i++) out.push(t.key(i)); return out; },
    getOwnPropertyDescriptor(t, p) { const v = typeof p === 'string' && !(p in t) ? t.getItem(p) : null; return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true }; },
  });
  const storage = () => {
    const m = new Map();
    const s = Object.create(Storage.prototype, hidden({
      _get: k => (m.has(k) ? m.get(k) : null), _set: (k, v) => { m.set(k, v); },
      _remove: k => { m.delete(k); }, _clear: () => m.clear(),
      _key: i => [...m.keys()][i] ?? null, _len: () => m.size,
    }));
    return storageProxy(s);
  };
  const lastingStorage = () => {
    if (H(OP.STORAGE, 'len') == null) return storage();
    const quota = () => new DOMException("The quota has been exceeded.", 'QuotaExceededError');
    const s = Object.create(Storage.prototype, hidden({
      _get: k => H(OP.STORAGE, 'get', k) ?? null,
      _set: (k, v) => { if (H(OP.STORAGE, 'set', k, v) === '!') throw quota(); },
      _remove: k => { H(OP.STORAGE, 'remove', k); }, _clear: () => { H(OP.STORAGE, 'clear'); },
      _key: i => H(OP.STORAGE, 'key', '' + i) ?? null, _len: () => +(H(OP.STORAGE, 'len') || 0),
    }));
    return storageProxy(s);
  };

  // fetch(): the browser loads the address after the script returns (from the same places
  // pages come from: built-in, @files, http) and answers with a 'fetched' message.
  const fetches = new Map();
  class Headers {
    constructor(init) {
      this._m = new Map();
      if (!init) return;
      if (init instanceof Headers) init._m.forEach((v, k) => this._m.set(k, v));
      else if (Array.isArray(init) || typeof init[Symbol.iterator] === 'function') for (const [k, v] of init) this.append(k, v);
      else for (const k of Object.keys(init)) this.append(k, init[k]);
    }
    get(k) { const v = this._m.get(String(k).toLowerCase()); return v === undefined ? null : v; }
    has(k) { return this._m.has(String(k).toLowerCase()); }
    set(k, v) { this._m.set(String(k).toLowerCase(), String(v)); }
    append(k, v) { k = String(k).toLowerCase(); const o = this._m.get(k); this._m.set(k, o === undefined ? String(v) : o + ', ' + v); }
    delete(k) { this._m.delete(String(k).toLowerCase()); }
    forEach(fn, self) { this._m.forEach((v, k) => fn.call(self, v, k, this)); }
    keys() { return this._m.keys(); }
    values() { return this._m.values(); }
    entries() { return this._m.entries(); }
    [Symbol.iterator]() { return this._m.entries(); }
    _lines() { let s = ''; this._m.forEach((v, k) => { s += k + ': ' + v + '\r\n'; }); return s; }
  }
  // Header lines from the browser ("name: value\r\n"...) as Headers.
  function parseHeaders(text) {
    const h = new Headers();
    for (const line of String(text || '').split(/\r?\n/)) { const i = line.indexOf(':'); if (i > 0) h.append(line.slice(0, i).trim(), line.slice(i + 1).trim()); }
    return h;
  }
  // The reply's final address and headers, from the browser.
  function replyHead(id, url) {
    const v = H(OP.FETCH_HEAD, '' + id);
    if (v === null) return { url, headers: new Headers() };
    const nl = v.indexOf('\n');
    return { url: v.slice(0, nl) || url, headers: parseHeaders(v.slice(nl + 1)) };
  }
  // ---- Streams (WHATWG) ----
  // ReadableStream with a default reader, WritableStream, TransformStream and the text
  // coding streams. Fetch bodies come over as a ReadableStream (`Response.body`), as
  // YouTube's player and other streaming pages read them: `body.getReader()` in a loop.
  class ReadableStreamDefaultController {
    constructor(s) { this._s = s; }
    get desiredSize() { const s = this._s; return s._state === 'errored' ? null : s._state === 'closed' ? 0 : s._hwm - s._queue.length; }
    enqueue(chunk) {
      const s = this._s;
      if (s._closing || s._state !== 'readable') throw new TypeError('Cannot enqueue a chunk into a closed ReadableStream');
      if (s._reads.length) s._reads.shift().ok({ value: chunk, done: false }); else s._queue.push(chunk);
      s._pullIfNeeded();
    }
    close() {
      const s = this._s;
      if (s._closing || s._state !== 'readable') throw new TypeError('Cannot close a closed ReadableStream');
      s._closing = true;
      if (!s._queue.length) s._close();
    }
    error(e) { this._s._error(e); }
    get byobRequest() { return null; }
  }
  class ReadableStreamDefaultReader {
    constructor(stream) {
      if (!(stream instanceof ReadableStream)) throw new TypeError('ReadableStreamDefaultReader needs a ReadableStream');
      if (stream._reader) throw new TypeError('ReadableStream is locked to a reader');
      this._s = stream; stream._reader = this;
      this._closed = new Promise((ok, bad) => { this._closedOk = ok; this._closedBad = bad; });
      this._closed.catch(() => {});
      if (stream._state === 'closed') this._closedOk(); else if (stream._state === 'errored') this._closedBad(stream._err);
    }
    get closed() { return this._closed; }
    read() { return this._s ? this._s._read() : Promise.reject(new TypeError('The reader was released')); }
    cancel(reason) { return this._s ? this._s._cancel(reason) : Promise.reject(new TypeError('The reader was released')); }
    releaseLock() {
      const s = this._s;
      if (!s) return;
      const gone = new TypeError('The reader was released');
      for (const r of s._reads.splice(0)) r.bad(gone);
      if (s._state === 'readable') { this._closedBad(gone); } else { this._closed = Promise.reject(gone); this._closed.catch(() => {}); }
      s._reader = null; this._s = null;
    }
  }
  class ReadableStream {
    constructor(source, strategy) {
      source = source || {};
      this._src = source; this._state = 'readable'; this._queue = []; this._reads = []; this._reader = null;
      this._closing = false; this._pulling = false; this._again = false; this._started = false; this._disturbed = false;
      const hwm = strategy && strategy.highWaterMark;
      this._hwm = hwm !== undefined ? +hwm : source.type === 'bytes' ? 0 : 1;
      const c = this._c = new ReadableStreamDefaultController(this);
      let started;
      try { started = source.start ? source.start(c) : undefined; } catch (e) { this._error(e); return; }
      Promise.resolve(started).then(() => { this._started = true; this._pullIfNeeded(); }, e => this._error(e));
    }
    get locked() { return !!this._reader; }
    _read() {
      this._disturbed = true;
      if (this._queue.length) {
        const value = this._queue.shift();
        if (this._closing && !this._queue.length) this._close(); else this._pullIfNeeded();
        return Promise.resolve({ value, done: false });
      }
      if (this._state === 'closed') return Promise.resolve({ value: undefined, done: true });
      if (this._state === 'errored') return Promise.reject(this._err);
      return new Promise((ok, bad) => { this._reads.push({ ok, bad }); this._pullIfNeeded(); });
    }
    _pullIfNeeded() {
      if (!this._started || this._state !== 'readable' || this._closing || !this._src.pull) return;
      if (!this._reads.length && this._queue.length >= this._hwm) return;
      if (this._pulling) { this._again = true; return; }
      this._pulling = true;
      Promise.resolve().then(() => this._src.pull(this._c)).then(() => {
        this._pulling = false;
        if (this._again) { this._again = false; this._pullIfNeeded(); }
      }, e => this._error(e));
    }
    _close() {
      if (this._state !== 'readable') return;
      this._state = 'closed';
      for (const r of this._reads.splice(0)) r.ok({ value: undefined, done: true });
      if (this._reader) this._reader._closedOk();
    }
    _error(e) {
      if (this._state !== 'readable') return;
      this._state = 'errored'; this._err = e; this._queue = [];
      for (const r of this._reads.splice(0)) r.bad(e);
      if (this._reader) this._reader._closedBad(e);
    }
    _cancel(reason) {
      this._disturbed = true;
      if (this._state === 'closed') return Promise.resolve();
      if (this._state === 'errored') return Promise.reject(this._err);
      this._queue = []; this._close();
      try { return Promise.resolve(this._src.cancel ? this._src.cancel(reason) : undefined).then(() => undefined); }
      catch (e) { return Promise.reject(e); }
    }
    cancel(reason) { return this._reader ? Promise.reject(new TypeError('Cannot cancel a locked ReadableStream')) : this._cancel(reason); }
    getReader(opts) {
      if (opts && opts.mode === 'byob') throw new TypeError('BYOB readers are not supported');
      return new ReadableStreamDefaultReader(this);
    }
    tee() {
      const reader = this.getReader();
      const c = [], live = [true, true];
      let reading = false;
      const pull = () => {
        if (reading) return;
        reading = true;
        return reader.read().then(({ value, done }) => {
          reading = false;
          for (let i = 0; i < 2; i++) if (live[i]) { try { done ? c[i].close() : c[i].enqueue(value); } catch (e) {} }
        }, e => { for (const x of c) x.error(e); });
      };
      const branch = i => new ReadableStream({
        start(ctl) { c[i] = ctl; }, pull,
        cancel(r) { live[i] = false; if (!live[0] && !live[1]) return reader.cancel(r); },
      });
      return [branch(0), branch(1)];
    }
    pipeTo(dest, opts) {
      opts = opts || {};
      const reader = this.getReader(), writer = dest.getWriter(), signal = opts.signal;
      return new Promise((ok, bad) => {
        let stop = false;
        const finish = (e, failed) => {
          stop = true;
          reader.releaseLock(); writer.releaseLock();
          failed ? bad(e) : ok();
        };
        if (signal) {
          const abort = () => {
            if (stop) return;
            stop = true;
            const r = signal.reason;
            Promise.all([opts.preventAbort ? null : writer.abort(r), opts.preventCancel ? null : this._cancel(r)]).catch(() => {}).then(() => finish(r, true));
          };
          if (signal.aborted) { abort(); return; }
          signal.addEventListener('abort', abort);
        }
        const step = () => {
          if (stop) return;
          reader.read().then(({ value, done }) => {
            if (stop) return;
            if (done) {
              if (opts.preventClose) finish();
              else writer.close().then(() => finish(), e => finish(e, true));
              return;
            }
            writer.write(value).then(step, e => {
              if (!opts.preventCancel) this._cancel(e);
              finish(e, true);
            });
          }, e => {
            if (!opts.preventAbort) writer.abort(e).catch(() => {});
            finish(e, true);
          });
        };
        step();
      });
    }
    pipeThrough(pair, opts) {
      this.pipeTo(pair.writable, opts).catch(() => {});
      return pair.readable;
    }
    values(opts) {
      const reader = this.getReader(), keep = opts && opts.preventCancel;
      return {
        next() { return reader.read().then(r => { if (r.done) reader.releaseLock(); return r; }); },
        return(value) {
          const done = () => { reader.releaseLock(); return { value, done: true }; };
          return keep ? Promise.resolve(done()) : reader.cancel(value).then(done);
        },
        [Symbol.asyncIterator]() { return this; },
      };
    }
    [Symbol.asyncIterator](opts) { return this.values(opts); }
    static from(source) {
      if (source instanceof ReadableStream) return source;
      const it = source[Symbol.asyncIterator] ? source[Symbol.asyncIterator]() : source[Symbol.iterator]();
      return new ReadableStream({
        pull(c) { return Promise.resolve(it.next()).then(r => r.done ? c.close() : c.enqueue(r.value)); },
        cancel(r) { return it.return ? it.return(r) : undefined; },
      }, { highWaterMark: 0 });
    }
  }
  class WritableStreamDefaultWriter {
    constructor(stream) {
      if (stream._writer) throw new TypeError('WritableStream is locked to a writer');
      this._s = stream; stream._writer = this;
    }
    get closed() { return this._s ? this._s._closed : Promise.reject(new TypeError('The writer was released')); }
    get ready() { return Promise.resolve(); }
    get desiredSize() { return this._s && this._s._state === 'writable' ? 1 : this._s && this._s._state === 'errored' ? null : 0; }
    write(chunk) { return this._s ? this._s._write(chunk) : Promise.reject(new TypeError('The writer was released')); }
    close() { return this._s ? this._s._end() : Promise.reject(new TypeError('The writer was released')); }
    abort(reason) { return this._s ? this._s._abort(reason) : Promise.reject(new TypeError('The writer was released')); }
    releaseLock() { if (this._s) { this._s._writer = null; this._s = null; } }
  }
  class WritableStream {
    constructor(sink) {
      sink = sink || {};
      this._sink = sink; this._state = 'writable'; this._writer = null;
      this._closed = new Promise((ok, bad) => { this._closedOk = ok; this._closedBad = bad; });
      this._closed.catch(() => {});
      const ac = new AbortController();
      this._ac = ac;
      this._c = { error: e => this._fail(e), signal: ac.signal };
      let started;
      try { started = sink.start ? sink.start(this._c) : undefined; } catch (e) { started = Promise.reject(e); }
      this._chain = Promise.resolve(started);
      this._chain.catch(e => this._fail(e));
    }
    get locked() { return !!this._writer; }
    getWriter() { return new WritableStreamDefaultWriter(this); }
    _fail(e) {
      if (this._state === 'errored' || this._state === 'closed') return;
      this._state = 'errored'; this._err = e; this._closedBad(e);
    }
    _then(f) {
      const p = this._chain.then(() => { if (this._state === 'errored') throw this._err; return f(); });
      this._chain = p.catch(() => {});
      return p.catch(e => { this._fail(e); throw e; });
    }
    _write(chunk) {
      if (this._state !== 'writable') return Promise.reject(this._state === 'errored' ? this._err : new TypeError('The stream is closing'));
      return this._then(() => this._sink.write ? this._sink.write(chunk, this._c) : undefined).then(() => undefined);
    }
    _end() {
      if (this._state !== 'writable') return Promise.reject(this._state === 'errored' ? this._err : new TypeError('The stream is closing'));
      this._state = 'closing';
      return this._then(() => this._sink.close ? this._sink.close() : undefined).then(() => { this._state = 'closed'; this._closedOk(); });
    }
    _abort(reason) {
      if (this._state === 'closed' || this._state === 'errored') return Promise.resolve();
      this._ac.abort(reason);
      this._fail(reason);
      return Promise.resolve(this._sink.abort ? this._sink.abort(reason) : undefined).then(() => undefined);
    }
    close() { return this._writer ? Promise.reject(new TypeError('Cannot close a locked WritableStream')) : this._end(); }
    abort(reason) { return this._writer ? Promise.reject(new TypeError('Cannot abort a locked WritableStream')) : this._abort(reason); }
  }
  class TransformStream {
    constructor(transformer) {
      transformer = transformer || {};
      let rc;
      this.readable = new ReadableStream({ start(c) { rc = c; } }, { highWaterMark: Infinity });
      const tc = {
        enqueue: v => rc.enqueue(v),
        error: e => { rc.error(e); this.writable._fail(e); },
        terminate: () => { try { rc.close(); } catch (e) {} },
        get desiredSize() { return rc.desiredSize; },
      };
      // A failing transformer errors both sides, so readers don't wait forever.
      const fail = e => { rc.error(e); throw e; };
      const run = f => { try { return Promise.resolve(f()).catch(fail); } catch (e) { return Promise.reject(e).catch(fail); } };
      const started = run(() => transformer.start ? transformer.start(tc) : undefined);
      this.writable = new WritableStream({
        start: () => started,
        write: chunk => run(() => transformer.transform ? transformer.transform(chunk, tc) : tc.enqueue(chunk)),
        close: () => run(() => transformer.flush ? transformer.flush(tc) : undefined).then(() => { try { rc.close(); } catch (e) {} }),
        abort: r => { rc.error(r); },
      });
    }
  }
  class DecompressionStream {
    constructor(format) {
      format = String(format);
      if (!['gzip','deflate','deflate-raw'].includes(format)) throw new TypeError('Unsupported compression format');
      const chunks = [];
      let length = 0;
      const pair = new TransformStream({
        transform(chunk) {
          const bytes = bytesOf(chunk);
          if (!bytes) throw new TypeError('Expected a BufferSource');
          length += bytes.length;
          if (length > 32 << 20) throw new RangeError('Compressed input exceeds limit');
          chunks.push(bytes.slice());
        },
        flush(controller) {
          const joined = new Uint8Array(length);
          let offset = 0;
          for (const bytes of chunks) { joined.set(bytes,offset); offset += bytes.length; }
          chunks.length = 0;
          const result = H(OP.DECOMPRESS | 0x10000, format, joined.buffer);
          if (!result) throw new TypeError('Invalid compressed data or decoded size exceeds limit');
          if (result.byteLength) controller.enqueue(new Uint8Array(result));
        },
      });
      Object.defineProperties(this, {readable:{value:pair.readable}, writable:{value:pair.writable}});
    }
  }
  class CountQueuingStrategy {
    constructor(o) { this.highWaterMark = o.highWaterMark; }
    size() { return 1; }
  }
  class ByteLengthQueuingStrategy {
    constructor(o) { this.highWaterMark = o.highWaterMark; }
    size(chunk) { return chunk.byteLength; }
  }
  // UTF-8 split across chunks: decode up to the last whole character, keep the rest.
  class TextDecoderStream extends TransformStream {
    constructor(label) {
      const dec = new TextDecoder(label);
      let held = new Uint8Array(0);
      super({
        transform(chunk, c) {
          const add = chunk instanceof ArrayBuffer ? new Uint8Array(chunk) : new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength);
          const b = new Uint8Array(held.length + add.length);
          b.set(held); b.set(add, held.length);
          let cut = b.length;
          if (dec.encoding === 'utf-8') {
            let i = b.length - 1, back = 0;
            while (i >= 0 && back < 3 && (b[i] & 0xC0) === 0x80) { i--; back++; }
            if (i >= 0) {
              const lead = b[i], need = lead >= 0xF0 ? 4 : lead >= 0xE0 ? 3 : lead >= 0xC0 ? 2 : 1;
              if (need > back + 1) cut = i;
            }
          }
          held = b.slice(cut);
          const text = dec.decode(b.subarray(0, cut));
          if (text) c.enqueue(text);
        },
        flush(c) { if (held.length) c.enqueue(dec.decode(held)); },
      });
      this.encoding = dec.encoding;
    }
  }
  class TextEncoderStream extends TransformStream {
    constructor() {
      const enc = new TextEncoder();
      super({ transform(chunk, c) { const b = enc.encode(String(chunk)); if (b.length) c.enqueue(b); } });
      this.encoding = 'utf-8';
    }
  }
  // Bytes of a body given to `new Response`/`new Request` or to fetch, or null for a
  // stream (read it with `readAll`).
  function plainBytes(body) {
    if (body === undefined || body === null) return new Uint8Array(0);
    if (body instanceof Uint8Array) return body;
    if (typeof body === 'string') return new TextEncoder().encode(body);
    if (body instanceof ArrayBuffer) return new Uint8Array(body.slice(0));
    if (ArrayBuffer.isView(body)) return new Uint8Array(body.buffer.slice(body.byteOffset, body.byteOffset + body.byteLength));
    if (body instanceof Blob) return body._b.slice();
    if (body instanceof ReadableStream) return null;
    return new TextEncoder().encode(String(body));
  }
  function readAll(stream) {
    const reader = stream.getReader(), parts = [];
    let n = 0;
    const step = () => reader.read().then(({ value, done }) => {
      if (done) {
        const out = new Uint8Array(n);
        let at = 0;
        for (const p of parts) { out.set(p, at); at += p.length; }
        return out;
      }
      const p = typeof value === 'string' ? new TextEncoder().encode(value) : value instanceof ArrayBuffer ? new Uint8Array(value) : new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
      parts.push(p); n += p.length;
      return step();
    });
    return step();
  }
  // Content-Type a body brings with it, if the headers have none.
  function bodyType(body, headers) {
    if (headers.has('content-type')) return;
    if (typeof body === 'string') headers.set('content-type', 'text/plain;charset=UTF-8');
    else if (body instanceof URLSearchParams) headers.set('content-type', 'application/x-www-form-urlencoded;charset=UTF-8');
    else if (body instanceof Blob && body.type) headers.set('content-type', body.type);
  }
  // A body as a stream of Uint8Array pieces, as a browser hands a download over.
  const BODY_PIECE = 16 * 1024;
  function bytesStream(take) {
    // take() runs once, on the first read.
    let bytes = null, at = 0;
    return new ReadableStream({
      type: 'bytes',
      pull(c) {
        if (bytes === null) bytes = take();
        if (at >= bytes.length) { c.close(); return; }
        c.enqueue(bytes.subarray(at, at + BODY_PIECE));
        at += BODY_PIECE;
      },
    });
  }
  // What Response and Request share: the body read once, as bytes, text, JSON, a Blob
  // or a stream.
  const BodyMixin = {
    get bodyUsed() { return this._used || !!(this._stream && this._stream._disturbed); },
    get body() {
      if (this._stream) return this._stream;
      if (this._id === null && this._src === null) return null;
      if (this._src instanceof ReadableStream) return this._stream = this._src;
      // The stream owns the bytes from here on, whatever later happens to _src (clone).
      const id = this._id, src = this._src;
      this._id = null;
      this._stream = bytesStream(id === null ? () => plainBytes(src) : () => {
        const v = H(OP.FETCH_BODY | 0x10000, '' + id);
        return v === null ? new Uint8Array(0) : new Uint8Array(v);
      });
      return this._stream;
    },
    // The whole body now (not for a stream body).
    _raw() {
      if (this._id !== null) {
        const v = H(OP.FETCH_BODY | 0x10000, '' + this._id);
        this._id = null;
        this._src = v === null ? new Uint8Array(0) : new Uint8Array(v);
        return this._src;
      }
      return plainBytes(this._src);
    },
    _take(kind) {
      if (this.bodyUsed) return Promise.reject(new TypeError('Body has already been used'));
      if (this._stream && this._stream.locked) return Promise.reject(new TypeError('The body is locked to a reader'));
      this._used = true;
      // Text straight from the browser when nothing has read the body yet.
      if ((kind === 'text' || kind === 'json') && this._id !== null && !this._stream) {
        const v = H(OP.FETCH_BODY, '' + this._id);
        this._id = null;
        const t = v === null ? '' : v;
        return kind === 'text' ? Promise.resolve(t) : new Promise(ok => ok(JSON.parse(t)));
      }
      const src = this._stream || (this._src instanceof ReadableStream ? this._src : null);
      return (src ? readAll(src) : Promise.resolve(this._id === null && this._src === null ? new Uint8Array(0) : this._raw())).then(b => {
        switch (kind) {
          case 'buffer': return b.byteOffset === 0 && b.byteLength === b.buffer.byteLength ? b.buffer : b.slice().buffer;
          case 'bytes': return b;
          case 'text': return new TextDecoder().decode(b);
          case 'json': return JSON.parse(new TextDecoder().decode(b));
          case 'blob': return new Blob([b], { type: this.headers.get('content-type') || '' });
          case 'form': {
            const f = new FormData();
            for (const [k, v] of new URLSearchParams(new TextDecoder().decode(b))) f.append(k, v);
            return f;
          }
        }
      });
    },
    arrayBuffer() { return this._take('buffer'); },
    bytes() { return this._take('bytes'); },
    text() { return this._take('text'); },
    json() { return this._take('json'); },
    blob() { return this._take('blob'); },
    formData() { return this._take('form'); },
    // A copy whose body can be read apart from this one's.
    _split() {
      if (this.bodyUsed) throw new TypeError('Cannot clone a used body');
      if (this._stream || this._src instanceof ReadableStream) {
        const [a, b] = (this._stream || this._src).tee();
        this._stream = null; this._src = a;
        return b;
      }
      if (this._id === null && this._src === null) return null;
      const bytes = this._raw();
      this._src = bytes;
      return bytes.slice();
    },
  };
  function withBody(cls) {
    for (const k of Object.getOwnPropertyNames(BodyMixin)) Object.defineProperty(cls.prototype, k, Object.getOwnPropertyDescriptor(BodyMixin, k));
  }
  const FROM_BROWSER = Symbol('fetched');
  const STATUS_TEXT = { 200: 'OK', 201: 'Created', 204: 'No Content', 206: 'Partial Content', 301: 'Moved Permanently', 302: 'Found', 304: 'Not Modified', 400: 'Bad Request', 401: 'Unauthorized', 403: 'Forbidden', 404: 'Not Found', 500: 'Internal Server Error', 503: 'Service Unavailable' };
  class Response {
    constructor(body, init) {
      this._used = false; this._stream = null; this.redirected = false;
      if (body === FROM_BROWSER) {
        // A load the browser made: (id, status, url, headers); the body stays there until read.
        const [id, status, url, headers] = init;
        this._id = id; this._src = null; this.status = status; this.url = url; this.headers = headers;
        this.statusText = STATUS_TEXT[status] || ''; this.type = 'basic';
      } else {
        init = init || {};
        const status = init.status === undefined ? 200 : +init.status;
        if (!(status >= 200 && status <= 599)) throw new RangeError('The status provided (' + init.status + ') is outside the range [200, 599].');
        this._id = null; this.status = status; this.url = ''; this.type = 'default';
        this.statusText = init.statusText === undefined ? '' : String(init.statusText);
        this.headers = new Headers(init.headers);
        this._src = body === undefined || body === null ? null : body instanceof URLSearchParams ? body.toString() : body;
        if (body !== undefined && body !== null) bodyType(body, this.headers);
      }
      this.ok = this.status >= 200 && this.status < 300;
    }
    clone() {
      const c = Object.create(Response.prototype);
      Object.assign(c, { status: this.status, statusText: this.statusText, ok: this.ok, url: this.url, type: this.type, redirected: this.redirected, headers: new Headers(this.headers), _used: false, _stream: null, _id: null });
      c._src = this._split();
      return c;
    }
    static error() { const r = new Response(null, { status: 200 }); r.status = 0; r.ok = false; r.type = 'error'; return r; }
    static redirect(url, status) {
      status = status === undefined ? 302 : +status;
      if (![301, 302, 303, 307, 308].includes(status)) throw new RangeError('Invalid status code');
      return new Response(null, { status, headers: { location: new URL(String(url), location.href).href } });
    }
    static json(data, init) {
      init = Object.assign({}, init);
      const headers = new Headers(init.headers);
      if (!headers.has('content-type')) headers.set('content-type', 'application/json');
      init.headers = headers;
      return new Response(JSON.stringify(data), init);
    }
  }
  withBody(Response);
  // A request body as the browser takes it: text, or bytes.
  function bodyBytes(body, headers) {
    if (body === undefined || body === null) return '';
    if (typeof body === 'string') { if (!headers.has('content-type')) headers.set('content-type', 'text/plain;charset=UTF-8'); return body; }
    if (body instanceof URLSearchParams) { if (!headers.has('content-type')) headers.set('content-type', 'application/x-www-form-urlencoded;charset=UTF-8'); return body.toString(); }
    if (body instanceof ArrayBuffer) return body;
    if (ArrayBuffer.isView(body)) return body.buffer.slice(body.byteOffset, body.byteOffset + body.byteLength);
    if (body instanceof Blob) { if (body.type && !headers.has('content-type')) headers.set('content-type', body.type); return body._b.slice().buffer; }
    return String(body);
  }
  // One request to the browser; `done(status, length)` runs when it is loaded.
  function ask(url, method, headers, body, done, credentials, stream) {
    // The body first: it may add a Content-Type the header lines must carry.
    const bytes = bodyBytes(body, headers) || '';
    const id = H(OP.FETCH, url, method, headers._lines(), bytes, credentials ? '1' : '', stream ? '1' : '');
    if (id === null) return null;
    fetches.set(+id, done);
    return +id;
  }
  function fetch(input, init) {
    init = init || {};
    const isReq = input instanceof Request;
    const slots = isReq ? requestSlots.get(input) : undefined;
    const like = isReq || (input && typeof input === 'object' && 'url' in input);
    const from = slots || input;
    const url = String(like ? from.url : input);
    const method = String(init.method || (like && from.method) || 'GET').toUpperCase();
    const headers = new Headers(init.headers || (like && from.headers) || undefined);
    const body = init.body !== undefined ? init.body : isReq ? input._src : like ? input.body : undefined;
    const signal = init.signal || (like ? from.signal : undefined);
    const credentials = String(init.credentials || (like && from.credentials) || 'same-origin') === 'include';
    if (signal && signal.aborted) return Promise.reject(signal.reason);
    if (/^blob:/i.test(url)) {
      const key = url.split('#', 1)[0];
      const blob = blobUrls.get(key);
      if (method !== 'GET' || !(blob instanceof Blob)) return Promise.reject(new TypeError('Failed to fetch ' + url));
      const head = { 'content-type': blob.type, 'content-length': String(blob.size) };
      const range = headers.get('range');
      let payload = blob, status = 200;
      if (range !== null) {
        const m = /^bytes=(\d*)-(\d*)$/i.exec(range);
        if (!m || (!m[1] && !m[2])) return Promise.reject(new TypeError('Invalid blob range'));
        const start = m[1] ? Number(m[1]) : Math.max(0, blob.size - Number(m[2]));
        const end = m[1] && m[2] ? Math.min(blob.size - 1, Number(m[2])) : blob.size - 1;
        if (start > end) return Promise.reject(new TypeError('Unsatisfiable blob range'));
        payload = blob.slice(start, end + 1, blob.type);
        head['content-length'] = String(payload.size);
        head['content-range'] = 'bytes ' + start + '-' + end + '/' + blob.size;
        status = 206;
      }
      const response = new Response(payload, { status, statusText: STATUS_TEXT[status], headers: head });
      response.url = key;
      response.type = 'basic';
      return Promise.resolve(response);
    }
    // data: addresses are answered here, as a browser does, without the network.
    if (/^data:/i.test(url)) {
      const comma = url.indexOf(',');
      if (comma < 0) return Promise.reject(new TypeError('Failed to fetch'));
      const meta = url.slice(5, comma), payload = url.slice(comma + 1);
      const b64 = /;base64$/i.test(meta);
      let bytes;
      try {
        if (b64) bytes = base64Bytes(payload.includes('%') ? decodeURIComponent(payload) : payload);
        else bytes = new TextEncoder().encode(decodeURIComponent(payload));
      } catch (e) { return Promise.reject(new TypeError('Failed to fetch')); }
      const type = (b64 ? meta.slice(0, -7) : meta) || 'text/plain;charset=US-ASCII';
      const r = new Response(bytes, { status: 200, statusText: 'OK', headers: { 'content-type': type } });
      try { Object.defineProperty(r, 'url', { value: url, configurable: true }); } catch (e) {}
      return Promise.resolve(r);
    }
    const send = body => new Promise((resolve, reject) => {
      let id = null;
      // Compare the page's timeout with the queued and active transport phases.
      const askedAt = signal ? performance.now() : 0;
      const abortTransport = stage => {
        const reason = signal.reason;
        let name = typeof reason;
        try { if (reason && typeof reason.name === 'string') name = reason.name.slice(0, 40); } catch (_) {}
        mseProbe('fetch-abort', id + ' ' + stage + ' elapsed_ms=' + Math.round(performance.now() - askedAt) + ' reason=' + name, 24);
        H(OP.FETCH_ABORT, '' + id);
      };
      const stop = () => {
        if (id !== null && fetches.delete(id)) { abortTransport('before-headers'); reject(signal.reason); }
      };
      id = ask(url, method, headers, body, (id, status, length, streamingBody) => {
        if (signal) signal.removeEventListener('abort', stop);
        if (status === 0) { reject(new TypeError('Failed to fetch ' + url)); return; }
        const head = replyHead(id, url);
        const r = new Response(FROM_BROWSER, [id, status, head.url, head.headers]);
        if (streamingBody) {
          r._id = null;
          r._src = streamingBody;
          if (signal) {
            const response = incomingBodies.get(id);
            const abort = () => { response.controller.error(signal.reason); abortTransport('body'); forgetIncoming(id); };
            signal.addEventListener('abort', abort);
            response.cleanup = () => signal.removeEventListener('abort', abort);
          }
        }
        r.redirected = head.url !== url && !url.startsWith('/') && url.indexOf('://') > 0;
        resolve(r);
      }, credentials, true);
      if (id === null) reject(new TypeError('Failed to fetch ' + url));
      else if (signal) signal.addEventListener('abort', stop);
    });
    return body instanceof ReadableStream ? readAll(body).then(send) : send(body);
  }
  // What a Request was made with, out of the page's reach: fetch uses these, as a
  // browser uses its internal slots. YouTube checks for a patched fetch by redefining
  // url/method on a data: Request and expecting the data: answer; reading the
  // properties instead POSTed to its player address, failed, and played nothing.
  const requestSlots = new WeakMap();
  class Request {
    constructor(input, init) {
      init = init || {};
      const from = input instanceof Request ? input : null;
      this.url = String(input && input.url || input);
      this.method = String(init.method || (from && from.method) || 'GET').toUpperCase();
      this.headers = new Headers(init.headers || (from && from.headers) || undefined);
      this.signal = init.signal || (from && from.signal) || new AbortController().signal;
      for (const k of ['mode', 'credentials', 'cache', 'redirect', 'referrer', 'referrerPolicy', 'integrity', 'keepalive', 'duplex'])
        this[k] = init[k] !== undefined ? init[k] : from ? from[k] : { mode: 'cors', credentials: 'same-origin', cache: 'default', redirect: 'follow', referrer: 'about:client', referrerPolicy: '', integrity: '', keepalive: false, duplex: undefined }[k];
      this.destination = '';
      this._id = null; this._used = false; this._stream = null;
      const body = init.body !== undefined ? init.body : from ? from._split() : null;
      if (body !== null && body !== undefined && (this.method === 'GET' || this.method === 'HEAD')) throw new TypeError('Request with GET/HEAD method cannot have body.');
      this._src = body === undefined || body === null ? null : body instanceof URLSearchParams ? body.toString() : body;
      if (this._src !== null) bodyType(body, this.headers);
      requestSlots.set(this, { url: this.url, method: this.method, headers: this.headers, signal: this.signal, credentials: this.credentials });
    }
    clone() {
      const c = Object.create(Request.prototype);
      Object.assign(c, this, { headers: new Headers(this.headers), _used: false, _stream: null, _id: null });
      c._src = this._split();
      const slots = requestSlots.get(this);
      if (slots) requestSlots.set(c, Object.assign({}, slots, { headers: c.headers }));
      return c;
    }
  }
  withBody(Request);
  const incomingBodies = new Map();
  function forgetIncoming(id) {
    const entry = incomingBodies.get(id);
    if (entry && entry.cleanup) entry.cleanup();
    incomingBodies.delete(id);
  }
  function fetchStart(id, status) {
    const receive = fetches.get(id);
    mseProbe(receive ? 'fetch-stream-delivered' : 'fetch-stream-discarded', id, 16);
    if (!receive) { H(OP.FETCH_HEAD, '' + id); return; }
    fetches.delete(id);
    const body = new ReadableStream({
      type: 'bytes',
      start(controller) { incomingBodies.set(id, { controller }); },
      cancel() { H(OP.FETCH_ABORT, '' + id); forgetIncoming(id); },
    });
    receive(id, status, 0, body);
  }
  function fetchChunk(id, end, size) {
    const entry = incomingBodies.get(id);
    const bytes = size ? H(OP.FETCH_BODY | 0x10000, '' + id) : null;
    if (!entry) return;
    if (end < 0) entry.controller.error(new TypeError('Network error while reading response'));
    else {
      if (bytes !== null) entry.controller.enqueue(new Uint8Array(bytes));
      if (end) entry.controller.close();
    }
    if (end) forgetIncoming(id);
  }
  function fetched(id, status, length) {
    const f = fetches.get(+id);
    if (length >= 256 * 1024) mseProbe(f ? 'large-fetch-delivered' : 'large-fetch-discarded', id + ' ' + length, 16);
    if (!f) { H(OP.FETCH_BODY | 0x10000, '' + id); return; }
    fetches.delete(+id);
    f(+id, status, length);
  }

  // XMLHttpRequest on the same loads as fetch. `async=false` is treated as async: the
  // browser loads between script turns, so a blocking load cannot be had.
  class XMLHttpRequest extends EventTarget {
    constructor() {
      super();
      this.readyState = 0; this.status = 0; this.statusText = ''; this.responseType = ''; this.response = null;
      this.responseURL = ''; this.timeout = 0; this.withCredentials = false; this.upload = new EventTarget();
      this._h = new Headers(); this._rh = new Headers(); this._id = null; this._text = '';
      this.onreadystatechange = this.onload = this.onerror = this.onloadend = this.onabort = this.ontimeout = this.onprogress = this.onloadstart = null;
    }
    get responseText() { if (this.responseType !== '' && this.responseType !== 'text') throw domError('responseText needs responseType text'); return this._text; }
    get responseXML() { return null; }
    // dispatchEvent also runs the `on<type>` property.
    _fire(type) { this.dispatchEvent(new Event(type)); }
    _state(n) { this.readyState = n; this._fire('readystatechange'); }
    open(method, url) { this._m = String(method || 'GET').toUpperCase(); this._u = String(url); this._h = new Headers(); this._id = null; this.status = 0; this._text = ''; this.response = null; this._state(1); }
    setRequestHeader(k, v) { if (this.readyState !== 1) throw domError('InvalidStateError'); this._h.append(k, v); }
    overrideMimeType() {}
    getResponseHeader(k) { return this._rh.get(k); }
    getAllResponseHeaders() { return this.readyState >= 2 ? this._rh._lines() : ''; }
    abort() { if (this._id !== null && fetches.delete(this._id)) H(OP.FETCH_ABORT, '' + this._id); this._id = null; this.readyState = 0; this._fire('abort'); this._fire('loadend'); }
    send(body) {
      if (this.readyState !== 1) throw domError('InvalidStateError');
      this._fire('loadstart');
      this._id = ask(this._u, this._m, this._h, this._m === 'GET' || this._m === 'HEAD' ? null : body, (id, status, length) => {
        if (this._id !== id) return;
        this._id = null;
        if (status === 0) { this.readyState = 4; this._fire('readystatechange'); this._fire('error'); this._fire('loadend'); return; }
        const head = replyHead(id, this._u);
        this.status = status; this.statusText = STATUS_TEXT[status] || ''; this.responseURL = head.url; this._rh = head.headers;
        this._state(2); this._state(3);
        const t = this.responseType;
        const v = H(t === 'arraybuffer' || t === 'blob' ? OP.FETCH_BODY | 0x10000 : OP.FETCH_BODY, '' + id);
        if (t === 'arraybuffer') this.response = v || new ArrayBuffer(0);
        else if (t === 'blob') { const b = v || new ArrayBuffer(0); this.response = { size: b.byteLength, type: head.headers.get('content-type') || '', arrayBuffer: () => Promise.resolve(b) }; }
        else if (t === 'json') { try { this.response = JSON.parse(v || ''); } catch (e) { this.response = null; } }
        else { this._text = v || ''; this.response = this._text; }
        this._fire('progress');
        this._state(4);
        this._fire('load'); this._fire('loadend');
      }, !!this.withCredentials);
      if (this._id === null) { const x = this; Promise.resolve().then(() => { x.readyState = 4; x._fire('readystatechange'); x._fire('error'); x._fire('loadend'); }); }
    }
  }
  Object.assign(XMLHttpRequest, { UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 });

  // WebSocket: the browser keeps the connection (op WS) and tells the page what
  // happens on it ('ws' messages); each message's bytes come over once (op WS_TAKE).
  const sockets = new Map();
  class CloseEvent extends Event {
    constructor(type, init) { super(type, init); this.code = (init && init.code) || 0; this.reason = (init && init.reason) || ''; this.wasClean = !!(init && init.wasClean); }
  }
  class WebSocket extends EventTarget {
    constructor(url, protocols) {
      super();
      let href;
      const raw = String(url).trim();
      if (/^wss?:\/\/[^/?#]+/i.test(raw)) href = raw.replace(/^wss?:/i, m => m.toLowerCase()).replace(/^(wss?:\/\/[^/?#]+)$/, '$1/');
      else try { href = new URL(raw, H(OP.LOCATION) || undefined).href; } catch (e) { throw domError("The URL '" + url + "' is invalid.", 'SyntaxError'); }
      href = href.replace(/^http(s?):/, 'ws$1:');
      if (!/^wss?:\/\//.test(href) || href.includes('#')) throw domError("The URL's scheme must be either 'ws' or 'wss'.", 'SyntaxError');
      const list = protocols === undefined ? [] : (Array.isArray(protocols) ? protocols : [protocols]).map(String);
      if (new Set(list).size !== list.length || list.some(p => !/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(p))) throw domError('The subprotocol is invalid.', 'SyntaxError');
      this.url = href; this.readyState = 0; this.protocol = ''; this.extensions = ''; this.binaryType = 'blob'; this.bufferedAmount = 0;
      this.onopen = this.onmessage = this.onerror = this.onclose = null;
      this._id = H(OP.WS, 'open', href, list.join(','));
      if (this._id == null) throw domError('Too many WebSockets.', 'SyntaxError');
      sockets.set(this._id, this);
    }
    send(data) {
      if (this.readyState === 0) throw domError('Still in CONNECTING state.', 'InvalidStateError');
      if (this.readyState !== 1) return;
      const id = '' + this._id;
      if (typeof data === 'string') H(OP.WS, 'send', id, 't', data);
      else if (data instanceof ArrayBuffer) H(OP.WS, 'send', id, 'b', data);
      else if (ArrayBuffer.isView(data)) H(OP.WS, 'send', id, 'b', data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength));
      else if (data instanceof Blob) H(OP.WS, 'send', id, 'b', data._b.slice().buffer);
      else H(OP.WS, 'send', id, 't', String(data));
    }
    close(code, reason) {
      if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999)) throw domError('The close code must be 1000 or 3000-4999.', 'InvalidAccessError');
      reason = reason === undefined ? '' : String(reason);
      if (new TextEncoder().encode(reason).length > 123) throw domError('The close reason is too long.', 'SyntaxError');
      if (this.readyState >= 2) return;
      this.readyState = 2;
      H(OP.WS, 'close', '' + this._id, '' + (code === undefined ? 1000 : code), reason);
    }
  }
  Object.assign(WebSocket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  Object.assign(WebSocket.prototype, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  function wsEvent(f) {
    const ws = sockets.get(f[1]);
    if (!ws) return;
    switch (f[2]) {
      case 'open': ws.readyState = 1; ws.protocol = f[3] || ''; ws.dispatchEvent(new Event('open')); break;
      case 'message': {
        const binary = f[3] === 'b';
        const v = H(binary ? OP.WS_TAKE | 0x10000 : OP.WS_TAKE, '' + ws._id);
        if (ws.readyState !== 1) break;
        const data = !binary ? (v ?? '') : ws.binaryType === 'arraybuffer' ? (v || new ArrayBuffer(0)) : new Blob([v || new ArrayBuffer(0)]);
        ws.dispatchEvent(new MessageEvent('message', { data, origin: ws.url.replace(/^(wss?:\/\/[^/]+).*$/, '$1') }));
        break;
      }
      case 'error': ws.dispatchEvent(new Event('error')); break;
      case 'close': ws.readyState = 3; sockets.delete(f[1]); ws.dispatchEvent(new CloseEvent('close', { code: +f[3] || 1006, wasClean: f[4] === '1', reason: f.slice(5).join('\t') })); break;
    }
  }

  // Blink's URLSearchParamsIterationSource keeps an index into the current list.
  // https://chromium.googlesource.com/chromium/src/+/9c154767b6158bf2ffafb6901db3f1b43fcc7d48/third_party/blink/renderer/core/url/url_search_params.cc
  function* queryItems(params, field) {
    for (let i = 0; i < params._l.length; i++) {
      const pair = params._l[i];
      yield field === undefined ? pair.slice() : pair[field];
    }
  }

  // Query strings.
  class URLSearchParams {
    constructor(init) {
      this._l = [];
      if (init instanceof URLSearchParams) this._l = init._l.map(p => p.slice());
      else if (init && typeof init === 'object') for (const k of Object.keys(init)) this._l.push([k, String(init[k])]);
      else {
        const dec = t => { try { return decodeURIComponent(t.replace(/\+/g, ' ')); } catch (e) { return t; } };
        for (const part of String(init || '').replace(/^\?/, '').split('&')) {
          if (!part) continue;
          const i = part.indexOf('=');
          this._l.push(i < 0 ? [dec(part), ''] : [dec(part.slice(0, i)), dec(part.slice(i + 1))]);
        }
      }
    }
    get(k) { const p = this._l.find(p => p[0] === String(k)); return p ? p[1] : null; }
    getAll(k) { return this._l.filter(p => p[0] === String(k)).map(p => p[1]); }
    has(k) { return this._l.some(p => p[0] === String(k)); }
    set(k, v) {
      k = String(k); v = String(v);
      const i = this._l.findIndex(p => p[0] === k);
      if (i < 0) this._l.push([k, v]);
      else { this._l[i][1] = v; this._l = this._l.filter((p, j) => j <= i || p[0] !== k); }
      this._sync();
    }
    append(k, v) { this._l.push([String(k), String(v)]); this._sync(); }
    delete(k) { this._l = this._l.filter(p => p[0] !== String(k)); this._sync(); }
    forEach(fn, thisArg) {
      if (typeof fn !== 'function') throw new TypeError('callback must be callable');
      for (const [key, value] of queryItems(this)) Reflect.apply(fn, thisArg, [value, key, this]);
    }
    entries() { return queryItems(this); }
    keys() { return queryItems(this, 0); }
    values() { return queryItems(this, 1); }
    [Symbol.iterator]() { return queryItems(this); }
    sort() { this._l.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this._sync(); }
    get size() { return this._l.length; }
    // A URL's own parameters write themselves back into its query.
    _sync() { if (this._u) { const q = this.toString(); this._u._q = q ? '?' + q : ''; } }
    toString() { const e = t => encodeURIComponent(t).replace(/%20/g, '+'); return this._l.map(([k, v]) => e(k) + '=' + e(v)).join('&'); }
  }
  // Addresses, split into their parts.
  class URL {
    constructor(u, base) {
      let href = String(u);
      if (!/^[a-z][a-z0-9+.-]*:/i.test(href)) {
        if (base === undefined) throw new TypeError('Invalid URL: ' + href);
        const b = String(base instanceof URL ? base.href : base);
        const origin = (/^[a-z]+:\/\/[^/?#]*/i.exec(b) || [''])[0];
        href = href.startsWith('//') ? b.replace(/:.*/, ':') + href : href.startsWith('/') ? origin + href
          // An empty, query-only or fragment-only reference keeps the base's path (and query).
          : href === '' || href.startsWith('#') ? b.replace(/#.*$/, '') + href
          : href.startsWith('?') ? b.replace(/[?#].*$/, '') + href
          : b.replace(/[?#].*$/, '').replace(/[^/]*$/, '') + href;
      }
      const m = /^([a-z][a-z0-9+.-]*:)(?:\/\/([^/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/i.exec(href) || [];
      this.protocol = (m[1] || '').toLowerCase(); this.host = m[2] || ''; this.pathname = m[3] || (this.host ? '/' : '');
      // Dot segments go away: /a/b/../c is /a/c.
      if (this.pathname.startsWith('/')) {
        const out = [];
        const parts = this.pathname.split('/');
        parts.forEach((p, i) => { if (p === '..') { if (out.length > 1) out.pop(); } else if (p !== '.' || i === parts.length - 1) out.push(p === '.' ? '' : p); });
        this.pathname = out.join('/') || '/';
      }
      this.hash = m[5] && m[5] !== '#' ? m[5] : '';
      // searchParams and search are one query: changing either changes the other.
      this.searchParams = new URLSearchParams();
      this.searchParams._u = this;
      this.search = m[4] || '';
    }
    get search() { return this._q; }
    set search(v) {
      v = String(v);
      this._q = v && v !== '?' ? (v[0] === '?' ? v : '?' + v) : '';
      this.searchParams._l = new URLSearchParams(this._q)._l;
    }
    get hash() { return this._h; }
    set hash(v) { v = String(v); this._h = v && v !== '#' ? (v[0] === '#' ? v : '#' + v) : ''; }
    set href(v) { const u = new URL(v); for (const k of ['protocol', 'host', 'pathname', 'search', 'hash']) this[k] = u[k]; }
    get hostname() { return this.host.replace(/:\d+$/, ''); }
    set hostname(v) { const p = this.port; this.host = String(v) + (p ? ':' + p : ''); }
    set port(v) { this.host = this.hostname + (v === '' || v == null ? '' : ':' + v); }
    get username() { return ''; }
    get password() { return ''; }
    get port() { const m = /:(\d+)$/.exec(this.host); return m ? m[1] : ''; }
    get origin() { return this.host ? this.protocol + '//' + this.host : 'null'; }
    get href() { return this.protocol + (this.host || this.protocol === 'file:' ? '//' + this.host : '') + this.pathname + this.search + this.hash; }
    toString() { return this.href; }
    toJSON() { return this.href; }
    static canParse(u, base) { try { new URL(u, base); return true; } catch (e) { return false; } }
    static parse(u, base) { try { return new URL(u, base); } catch (e) { return null; } }
    static createObjectURL(o) { const id = 'blob:' + location.origin + '/' + crypto.randomUUID(); blobUrls.set(id, o); if (o instanceof MediaSource) mseProbe('object-url', '', 4); return id; }
    static revokeObjectURL(id) { blobUrls.delete(id); }
  }
  const blobUrls = new Map();

  // ---- Custom elements ----
  const customByName = new Map(), customByClass = new Map(), customWaiting = new Map();
  let upgrading = null;
  // Builds every custom element under `root` now, in tree order, as a browser does at
  // the end of importNode/cloneNode/innerHTML. Built lazily (when a script first
  // touched one), Polymer elements met the wrong host: YouTube's buttons registered
  // with whichever element was stamping at the time and became ready before they had
  // any content. Template contents are inert and stay unbuilt.
  function inertTemplates(root) {
    if (root.localName === 'template') { root.content; return; }
    if (root.querySelectorAll) for (const t of root.querySelectorAll('template')) t.content;
  }
  function upgradeTree(root) {
    if (!customByName.size || !root || !root.querySelectorAll) return;
    inertTemplates(root);
    root.querySelectorAll('*');
  }
  function connected(root) {
    inertTemplates(root);
    const all = [root, ...(root.querySelectorAll ? root.querySelectorAll('*') : [])];
    for (const el of all) if (customByName.has(el.localName) && typeof el.connectedCallback === 'function' && !el._sxConnected) {
      el._sxConnected = true;
      try { el.connectedCallback(); } catch (e) { log(2, [e]); }
    }
  }
  const customElements = {
    define(name, cls) {
      name = String(name).toLowerCase();
      if (customByName.has(name)) throw domError('"' + name + '" has already been defined as a custom element');
      customByName.set(name, cls); customByClass.set(cls, name);
      // Elements already in the page become instances of the new class.
      for (const up of document.querySelectorAll(name)) {
        // Upgraded in place: references the page holds keep their listeners and state.
        // (One the page never touched was just made as the class, by wrap.)
        if (!(up instanceof cls)) {
          Object.setPrototypeOf(up, cls.prototype);
          upgrading = { id: up._id, tag: up._tag, existing: up };
          try { new cls(); } catch (e) { log(2, [e]); } finally { upgrading = null; }
        }
        const attrs = cls.observedAttributes || [];
        if (typeof up.attributeChangedCallback === 'function') for (const a of attrs) if (up.hasAttribute(a)) { try { up.attributeChangedCallback(a, null, up.getAttribute(a)); } catch (e) { log(2, [e]); } }
        if (up.isConnected) connected(up);
      }
      const w = customWaiting.get(name);
      if (w) { customWaiting.delete(name); w.forEach(f => f(cls)); }
    },
    get(name) { return customByName.get(String(name).toLowerCase()); },
    getName(cls) { return customByClass.get(cls) || null; },
    whenDefined(name) {
      name = String(name).toLowerCase();
      if (customByName.has(name)) return Promise.resolve(customByName.get(name));
      return new Promise(r => { const l = customWaiting.get(name) || []; l.push(r); customWaiting.set(name, l); });
    },
    upgrade() {},
  };

  // ---- Smaller browser APIs ----
  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  // Built in pieces and joined: adding to one string each step copied it every time.
  function btoa(s) {
    s = String(s);
    const out = [];
    for (let i = 0; i < s.length; i += 3) {
      const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
      if (a > 255 || b > 255 || c > 255) throw domError('The string to be encoded contains characters outside of the Latin1 range.');
      const n = (a << 16) | ((b || 0) << 8) | (c || 0);
      out.push(B64[n >> 18] + B64[(n >> 12) & 63] + (i + 1 < s.length ? B64[(n >> 6) & 63] : '=') + (i + 2 < s.length ? B64[n & 63] : '='));
    }
    return out.join('');
  }
  function latin1(codes, n) {
    const parts = [];
    for (let i = 0; i < n; i += 8192) parts.push(String.fromCharCode.apply(null, codes.subarray(i, Math.min(n, i + 8192))));
    return parts.join('');
  }
  function base64Bytes(s) {
    const bytes = H(OP.BASE64_DECODE | 0x10000, String(s));
    if (bytes === null) throw domError('The string to be decoded is not correctly encoded.');
    return new Uint8Array(bytes);
  }
  function atob(s) {
    const bytes = base64Bytes(s);
    return latin1(bytes, bytes.length);
  }
  // UTF-8 both ways is the engine's (a byte at a time in script took seconds on a
  // large response).
  function decodeView(buf) {
    const b = buf instanceof ArrayBuffer ? new Uint8Array(buf) : new Uint8Array(buf.buffer || buf, buf.byteOffset || 0, buf.byteLength === undefined ? buf.length : buf.byteLength);
    return b;
  }
  function wholeBuffer(b) { return b.byteOffset === 0 && b.buffer instanceof ArrayBuffer && b.byteLength === b.buffer.byteLength ? b.buffer : b.slice().buffer; }
  function utf8Decode(b) {
    if (!b.length) return '';
    const out = H(OP.UTF8_DECODE, wholeBuffer(b));
    return out == null ? '' : out;
  }
  function utf8Encode(s) {
    if (!s.length) return new Uint8Array(0);
    const out = H(OP.UTF8_ENCODE | 0x10000, s);
    return out == null ? new Uint8Array(0) : new Uint8Array(out);
  }
  class TextEncoder {
    get encoding() { return 'utf-8'; }
    encode(s) { return utf8Encode(s === undefined ? '' : String(s)); }
    encodeInto(s, dest) {
      const b = utf8Encode(String(s));
      let n = Math.min(b.length, dest.length);
      // Whole characters only.
      if (n < b.length) while (n > 0 && (b[n] & 0xC0) === 0x80) n--;
      dest.set(b.subarray(0, n));
      return { read: n === b.length ? String(s).length : utf8Decode(b.subarray(0, n)).length, written: n };
    }
  }
  class TextDecoder {
    constructor(label, options) {
      this.encoding = String(label || 'utf-8').trim().toLowerCase().replace('utf8', 'utf-8').replace('unicode-1-1-utf-8', 'utf-8');
      this.fatal = !!(options && options.fatal);
      this.ignoreBOM = !!(options && options.ignoreBOM);
    }
    decode(buf) {
      if (buf === undefined) return '';
      const b = decodeView(buf);
      if (this.encoding !== 'utf-8') return latin1(b, b.length);
      let out = utf8Decode(b);
      if (!this.ignoreBOM && out.charCodeAt(0) === 0xFEFF) out = out.slice(1);
      if (this.fatal && out.indexOf('\uFFFD') >= 0 && utf8Encode(out).length !== b.length - (b[0] === 0xEF && b[1] === 0xBB && b[2] === 0xBF && !this.ignoreBOM ? 3 : 0)) throw new TypeError('The encoded data was not valid.');
      return out;
    }
  }
  function structuredClone(v, seen) {
    seen = seen || new Map();
    if (v === null || typeof v !== 'object') { if (typeof v === 'function' || typeof v === 'symbol') throw domError('could not be cloned', 'DataCloneError'); return v; }
    if (seen.has(v)) return seen.get(v);
    let out;
    if (v instanceof Date) out = new Date(v.getTime());
    else if (v instanceof RegExp) out = new RegExp(v.source, v.flags);
    else if (ArrayBuffer.isView(v)) out = new v.constructor(v);
    else if (v instanceof ArrayBuffer) out = v.slice(0);
    else if (v instanceof Map) { out = new Map(); seen.set(v, out); v.forEach((x, k) => out.set(structuredClone(k, seen), structuredClone(x, seen))); return out; }
    else if (v instanceof Set) { out = new Set(); seen.set(v, out); v.forEach(x => out.add(structuredClone(x, seen))); return out; }
    else if (Array.isArray(v)) { out = []; seen.set(v, out); v.forEach((x, i) => { out[i] = structuredClone(x, seen); }); return out; }
    else { out = {}; seen.set(v, out); for (const k of Object.keys(v)) out[k] = structuredClone(v[k], seen); return out; }
    seen.set(v, out);
    return out;
  }
  // ---- Geometry, ranges, animations ----
  class DOMRectReadOnly {
    constructor(x, y, w, h) { this.x = +x || 0; this.y = +y || 0; this.width = +w || 0; this.height = +h || 0; }
    get left() { return Math.min(this.x, this.x + this.width); }
    get top() { return Math.min(this.y, this.y + this.height); }
    get right() { return Math.max(this.x, this.x + this.width); }
    get bottom() { return Math.max(this.y, this.y + this.height); }
    toJSON() { const { x, y, width, height, left, top, right, bottom } = this; return { x, y, width, height, left, top, right, bottom }; }
    static fromRect(r) { r = r || {}; return new this(r.x, r.y, r.width, r.height); }
  }
  class DOMRect extends DOMRectReadOnly {}
  // A Range: a stretch of one node's children (or text), which is what pages use them
  // for (selecting an element's contents, parsing markup in context, measuring).
  class Range {
    constructor() { this.startContainer = this.endContainer = document; this.startOffset = this.endOffset = 0; }
    get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
    get commonAncestorContainer() { for (let n = this.startContainer; n; n = n.parentNode) if (n.contains(this.endContainer)) return n; return document; }
    setStart(n, o) { this.startContainer = n; this.startOffset = o >>> 0; if (this.endContainer === n && this.endOffset < this.startOffset) this.endOffset = this.startOffset; }
    setEnd(n, o) { this.endContainer = n; this.endOffset = o >>> 0; }
    _at(n, d) { const p = n.parentNode; return [p, p ? p.childNodes.indexOf(n) + d : 0]; }
    setStartBefore(n) { this.setStart(...this._at(n, 0)); }
    setStartAfter(n) { this.setStart(...this._at(n, 1)); }
    setEndBefore(n) { this.setEnd(...this._at(n, 0)); }
    setEndAfter(n) { this.setEnd(...this._at(n, 1)); }
    selectNode(n) { this.setStartBefore(n); this.setEndAfter(n); }
    selectNodeContents(n) { this.setStart(n, 0); this.setEnd(n, n.nodeType === 3 ? n.data.length : n.childNodes.length); }
    collapse(toStart) { if (toStart) this.setEnd(this.startContainer, this.startOffset); else this.setStart(this.endContainer, this.endOffset); }
    cloneRange() { const r = new Range(); r.setStart(this.startContainer, this.startOffset); r.setEnd(this.endContainer, this.endOffset); return r; }
    detach() {}
    // The nodes wholly inside, when both ends are in one element.
    _nodes() { const c = this.startContainer; return c === this.endContainer && c.nodeType !== 3 ? c.childNodes.slice(this.startOffset, this.endOffset) : []; }
    cloneContents() { const f = new DocumentFragment(); for (const n of this._nodes()) f.appendChild(n.cloneNode(true)); return f; }
    extractContents() { const f = new DocumentFragment(); for (const n of this._nodes()) f.appendChild(n); this.collapse(true); return f; }
    deleteContents() {
      const c = this.startContainer;
      if (c.nodeType === 3 && c === this.endContainer) { const d = c.data; c.data = d.slice(0, this.startOffset) + d.slice(this.endOffset); }
      else for (const n of this._nodes()) n.remove();
      this.collapse(true);
    }
    insertNode(n) {
      const c = this.startContainer;
      if (c.nodeType === 3) { const p = c.parentNode; if (p) p.insertBefore(n, c.nextSibling); return; }
      c.insertBefore(n, c.childNodes[this.startOffset] || null);
    }
    surroundContents(el) { const f = this.extractContents(); el.appendChild(f); this.insertNode(el); this.selectNode(el); }
    createContextualFragment(html) { const f = new DocumentFragment(); f.innerHTML = String(html); return f; }
    getBoundingClientRect() {
      const n = this._nodes(), c = this.startContainer;
      const els = n.length ? n.filter(x => x.nodeType === 1) : [c.nodeType === 3 ? c.parentNode : c].filter(x => x && x.nodeType === 1);
      if (!els.length) return new DOMRect(0, 0, 0, 0);
      const rs = els.map(e => e.getBoundingClientRect());
      const l = Math.min(...rs.map(r => r.left)), t = Math.min(...rs.map(r => r.top));
      return new DOMRect(l, t, Math.max(...rs.map(r => r.right)) - l, Math.max(...rs.map(r => r.bottom)) - t);
    }
    getClientRects() { return [this.getBoundingClientRect()]; }
    toString() { const c = this.startContainer; return c.nodeType === 3 && c === this.endContainer ? c.data.slice(this.startOffset, this.endOffset) : this._nodes().map(n => n.textContent).join(''); }
  }
  Range.START_TO_START = 0; Range.START_TO_END = 1; Range.END_TO_END = 2; Range.END_TO_START = 3;
  // Web Animations: an animation runs for its time, then holds its last keyframe when
  // its fill says so; `finished` and `onfinish` tell the page. (The frames in between
  // are not drawn: CSS animations and transitions are the drawn path.)
  const animations = [];
  const documentTimeline = { get currentTime() { return performance.now(); } };
  class KeyframeEffect {
    constructor(target, frames, opts) {
      this.target = target;
      const o = typeof opts === 'number' ? { duration: opts } : Object.assign({}, opts || {});
      this._t = { duration: +o.duration || 0, delay: +o.delay || 0, endDelay: +o.endDelay || 0, iterations: o.iterations === undefined ? 1 : +o.iterations, fill: o.fill || 'auto', easing: o.easing || 'linear', direction: o.direction || 'normal' };
      this._frames = Array.isArray(frames) ? frames.slice() : frames ? (() => {
        const keys = Object.keys(frames), n = Math.max(0, ...keys.map(k => [].concat(frames[k]).length)), out = [];
        for (let i = 0; i < n; i++) { const f = {}; for (const k of keys) { const v = [].concat(frames[k]); f[k] = v[Math.min(i, v.length - 1)]; } out.push(f); }
        return out;
      })() : [];
    }
    getKeyframes() { return this._frames.slice(); }
    setKeyframes(f) { this._frames = new KeyframeEffect(null, f)._frames; }
    getTiming() { return Object.assign({}, this._t); }
    getComputedTiming() { const t = this._t; return Object.assign({}, t, { activeDuration: t.duration * t.iterations, endTime: t.delay + t.duration * t.iterations + t.endDelay }); }
    updateTiming(t) { Object.assign(this._t, t || {}); }
    _end() { const t = this._t; return Math.max(0, t.delay + (Number.isFinite(t.iterations) ? t.duration * t.iterations : 0) + t.endDelay); }
    _hold() {
      const t = this._t, f = this._frames, el = this.target;
      if (!el || !f.length || !(t.fill === 'forwards' || t.fill === 'both')) return;
      const reversed = t.direction === 'reverse' || (t.direction === 'alternate' && t.iterations % 2 === 0) || (t.direction === 'alternate-reverse' && t.iterations % 2 === 1);
      const last = reversed ? f[0] : f[f.length - 1];
      for (const k of Object.keys(last)) if (!/^(offset|easing|composite)$/.test(k)) el.style[k] = last[k];
    }
  }
  class Animation extends EventTarget {
    constructor(effect, timeline) {
      super();
      this.effect = effect || null; this.timeline = timeline || documentTimeline; this.id = ''; this.playbackRate = 1;
      this.playState = 'idle'; this.pending = false; this.onfinish = null; this.oncancel = null; this.onremove = null;
      this._start = null; this._held = 0; this._timer = null; this.replaceState = 'active';
      this._fresh();
    }
    _fresh() { this.finished = new Promise((ok, no) => { this._ok = ok; this._no = no; }); this.finished.catch(() => {}); this.ready = Promise.resolve(this); }
    get currentTime() { return this.playState === 'running' ? this._held + (performance.now() - this._start) * this.playbackRate : this.playState === 'idle' ? null : this._held; }
    set currentTime(v) { this._held = +v || 0; if (this.playState === 'running') { this._start = performance.now(); this._arm(); } }
    get startTime() { return this.playState === 'running' ? this._start : null; }
    _left() { return this.effect ? Math.max(0, (this.effect._end() - this._held) / (this.playbackRate || 1)) : 0; }
    _arm() {
      if (this._timer !== null) timers.delete(this._timer);
      this._timer = null;
      if (this.effect && !Number.isFinite(this.effect._t.iterations)) return;
      this._timer = addTimer(() => { this._timer = null; this.finish(); }, this._left(), [], false);
    }
    play() {
      if (this.playState === 'running') return;
      if (this.playState === 'finished') { this._held = 0; this._fresh(); }
      this.playState = 'running'; this._start = performance.now();
      const el = this.effect && this.effect.target;
      if (el) { (el._anims || (el._anims = [])).push(this); }
      if (!animations.includes(this)) animations.push(this);
      this._arm();
    }
    pause() { if (this.playState !== 'running') return; this._held = this.currentTime; this.playState = 'paused'; if (this._timer !== null) timers.delete(this._timer); this._timer = null; }
    _drop() {
      const i = animations.indexOf(this); if (i >= 0) animations.splice(i, 1);
      const el = this.effect && this.effect.target;
      if (el && el._anims) el._anims = el._anims.filter(a => a !== this);
      if (this._timer !== null) timers.delete(this._timer);
      this._timer = null;
    }
    finish() {
      if (this.playState === 'finished') return;
      this._held = this.effect ? this.effect._end() : 0;
      this.playState = 'finished'; this._drop();
      if (this.effect) this.effect._hold();
      this._ok(this);
      const ev = new Event('finish'); ev.currentTime = this._held; ev.timelineTime = performance.now();
      this.dispatchEvent(ev);
    }
    cancel() {
      if (this.playState === 'idle') return;
      this.playState = 'idle'; this._held = 0; this._drop();
      this._no(domError('The user aborted a request.', 'AbortError')); this._fresh();
      this.dispatchEvent(new Event('cancel'));
    }
    reverse() { this.playbackRate = -this.playbackRate; }
    updatePlaybackRate(r) { this.playbackRate = +r || 0; }
    commitStyles() { if (this.effect) { const t = this.effect._t.fill; this.effect._t.fill = 'forwards'; this.effect._hold(); this.effect._t.fill = t; } }
    persist() { this.replaceState = 'persisted'; }
  }

  // ---- Messages ----
  class MessageEvent extends Event {
    constructor(type, init) {
      super(type, init); init = init || {};
      this.data = init.data === undefined ? null : init.data; this.origin = init.origin || ''; this.lastEventId = init.lastEventId || '';
      this.source = init.source || null; this.ports = init.ports || [];
    }
  }
  // Message ports deliver in a task of their own (pages and frameworks use a
  // MessageChannel to schedule work after the current task).
  class MessagePort extends EventTarget {
    constructor() { super(); this._other = null; this._started = false; this._closed = false; this._queue = []; this._onmessage = null; this.onmessageerror = null; }
    get onmessage() { return this._onmessage; }
    set onmessage(f) { this._onmessage = typeof f === 'function' ? f : null; if (this._onmessage) this.start(); }
    addEventListener(type, fn, opts) { super.addEventListener(type, fn, opts); }
    postMessage(data) {
      const o = this._other;
      if (!o || this._closed) return;
      const d = structuredClone(data);
      addTimer(() => o._arrive(d), 0, [], false);
    }
    _arrive(d) {
      if (this._closed) return;
      if (!this._started) { this._queue.push(d); return; }
      this.dispatchEvent(new MessageEvent('message', { data: d }));
    }
    start() {
      if (this._started) return;
      this._started = true;
      const q = this._queue; this._queue = [];
      for (const d of q) addTimer(() => this._arrive(d), 0, [], false);
    }
    close() { this._closed = true; if (this._other) this._other._other = null; }
  }
  // Parent messages run on later tasks. Each pump executes one bounded worker
  // task and delivers at most one reply before yielding to the page.
  const workerStates = new WeakMap();
  function armWorker(worker, delay) {
    const s = workerStates.get(worker);
    if (!s || s.closed) return;
    if (s.timer !== null) timers.delete(s.timer);
    // An opaque task key cannot be cancelled through page timer IDs.
    s.timer = {};
    timers.set(s.timer,{due:performance.now()+delay, every:0, args:[], fn:() => {
      s.timer = null;
      if (s.closed) return;
      const state = H(96,'pump',s.id);
      if (state === 'message') {
        const data = workerCodec.unpack(H(96|65536,'take',s.id));
        try { worker.dispatchEvent(new MessageEvent('message',{data})); }
        finally { armWorker(worker,0); }
      } else if (state == null || state === 'closed' || state.startsWith('error\t')) {
        s.closed = true;
        if (state !== 'closed') {
          const e = new Event('error',{cancelable:true});
          e.message = state?.slice(6) || 'Worker stopped';
          worker.dispatchEvent(e);
        }
      } else if (Number(state) >= 0) armWorker(worker,Number(state));
    }});
  }
  class Worker extends EventTarget {
    constructor(url, options = {}) {
      super();
      if ((options.type ?? 'classic') !== 'classic') throw domError('Only classic workers are available','NotSupportedError');
      const address = String(url), blob = blobUrls.get(address);
      if (!(blob instanceof Blob)) throw domError('Worker requires a live local Blob URL','SecurityError');
      const id = H(96,'new',wholeBuffer(blob._b),address,String(options.name ?? ''));
      if (id == null) throw domError('Worker resource limit reached','QuotaExceededError');
      workerStates.set(this,{id,closed:false,timer:null});
      armWorker(this,0);
    }
    postMessage(data, transfer) {
      const s = workerStates.get(this);
      if (s.closed) return;
      workerCodec.post(bytes => H(96,'post',s.id,bytes), data, transfer);
      armWorker(this,0);
    }
    terminate() {
      const s = workerStates.get(this);
      if (!s.closed) H(96,'terminate',s.id);
      s.closed = true;
      if (s.timer !== null) timers.delete(s.timer);
      s.timer = null;
    }
  }
  globalThis.Worker = Worker;
  class MessageChannel {
    constructor() { this.port1 = new MessagePort(); this.port2 = new MessagePort(); this.port1._other = this.port2; this.port2._other = this.port1; }
  }
  const channels = new Map();
  class BroadcastChannel extends EventTarget {
    constructor(name) { super(); this.name = String(name); this.onmessage = null; (channels.get(this.name) || channels.set(this.name, new Set()).get(this.name)).add(this); }
    postMessage(data) {
      const set = channels.get(this.name);
      if (!set || !set.has(this)) throw domError('BroadcastChannel is closed.', 'InvalidStateError');
      for (const c of set) if (c !== this) { const d = structuredClone(data); addTimer(() => { if (set.has(c)) c.dispatchEvent(new MessageEvent('message', { data: d, origin: location.origin })); }, 0, [], false); }
    }
    close() { const set = channels.get(this.name); if (set) set.delete(this); }
  }
  function postMessage(data, target, transfer) {
    const origin = typeof target === 'object' && target !== null ? target.targetOrigin || '/' : target === undefined ? '/' : String(target);
    if (origin !== '*' && origin !== '/' && origin.replace(/\/$/, '') !== location.origin) return;
    const d = structuredClone(data);
    const ports = Array.isArray(transfer) ? transfer.filter(p => p instanceof MessagePort) : (target && target.transfer) || [];
    addTimer(() => window.dispatchEvent(new MessageEvent('message', { data: d, origin: location.origin, source: window, ports })), 0, [], false);
  }

  // ---- Intl ----
  // The engine has no Intl, so here is the part pages lean on, for English
  // ('en-US') and the machine's clock (UTC): numbers, dates, plurals, lists, relative
  // times, and comparing strings.
  const LOCALE = 'en-US';
  const locales = l => [LOCALE];
  function group(s) { return s.replace(/\B(?=(\d{3})+(?!\d))/g, ','); }
  class NumberFormat {
    constructor(l, o) {
      o = Object.assign({}, o || {});
      const style = o.style || 'decimal', cur = style === 'currency';
      const minF = o.minimumFractionDigits !== undefined ? +o.minimumFractionDigits : cur ? 2 : 0;
      const maxF = o.maximumFractionDigits !== undefined ? Math.max(+o.maximumFractionDigits, minF) : cur ? Math.max(2, minF) : style === 'percent' ? Math.max(0, minF) : Math.max(3, minF);
      this._o = { locale: LOCALE, numberingSystem: 'latn', style, currency: o.currency ? String(o.currency).toUpperCase() : undefined, currencyDisplay: o.currencyDisplay || 'symbol',
        unit: o.unit, unitDisplay: o.unitDisplay || 'short', minimumIntegerDigits: +o.minimumIntegerDigits || 1, minimumFractionDigits: minF, maximumFractionDigits: maxF,
        maximumSignificantDigits: o.maximumSignificantDigits, minimumSignificantDigits: o.minimumSignificantDigits,
        useGrouping: o.useGrouping === undefined ? 'auto' : o.useGrouping, notation: o.notation || 'standard', compactDisplay: o.compactDisplay || 'short', signDisplay: o.signDisplay || 'auto' };
      // As in other engines, `format` works detached from its formatter (arr.map(nf.format)).
      this.format = this.format.bind(this);
    }
    resolvedOptions() { const r = {}; for (const k of Object.keys(this._o)) if (this._o[k] !== undefined) r[k] = this._o[k]; return r; }
    _digits(n, minF, maxF) {
      const o = this._o;
      let s;
      if (o.maximumSignificantDigits) { s = String(+n.toPrecision(+o.maximumSignificantDigits)); }
      else { s = n.toFixed(maxF); if (s.includes('.')) { s = s.replace(/0+$/, ''); const f = (s.split('.')[1] || '').length; if (f < minF) s += '0'.repeat(minF - f); s = s.replace(/\.$/, ''); } }
      let [i, f] = s.split('.');
      if (i.length < o.minimumIntegerDigits) i = '0'.repeat(o.minimumIntegerDigits - i.length) + i;
      if (o.useGrouping !== false && !(o.useGrouping === 'min2' && i.length < 5)) i = group(i);
      return f ? i + '.' + f : i;
    }
    format(v) {
      const o = this._o;
      let n = typeof v === 'bigint' ? Number(v) : +v;
      if (Number.isNaN(n)) return 'NaN';
      const neg = n < 0 || Object.is(n, -0) && o.signDisplay === 'negative';
      n = Math.abs(n);
      let body;
      if (!Number.isFinite(n)) body = '∞';
      else if (o.style === 'percent') body = this._digits(n * 100, o.minimumFractionDigits, o.maximumFractionDigits) + '%';
      else if (o.notation === 'compact') {
        const steps = o.compactDisplay === 'long' ? [[1e12, ' trillion'], [1e9, ' billion'], [1e6, ' million'], [1e3, ' thousand']] : [[1e12, 'T'], [1e9, 'B'], [1e6, 'M'], [1e3, 'K']];
        const st = steps.find(([d]) => n >= d * 0.9995);
        const x = st ? n / st[0] : n;
        const r = x < 100 && o.maximumFractionDigits >= 1 && o.maximumSignificantDigits === undefined ? +x.toPrecision(2) : Math.round(x);
        body = (r >= 1000 ? group(String(r)) : String(r)) + (st ? st[1] : '');
      }
      else if (o.notation === 'scientific' || o.notation === 'engineering') body = n.toExponential(Math.min(o.maximumFractionDigits, 20)).replace(/\.?0+e/, 'e').replace('e+', 'E').replace('e', 'E');
      else body = this._digits(n, o.minimumFractionDigits, o.maximumFractionDigits);
      if (o.style === 'currency') {
        const sym = { USD: '$', EUR: '€', GBP: '£', JPY: '¥', INR: '₹', KRW: '₩', CNY: 'CN¥', CAD: 'CA$', AUD: 'A$' }[o.currency];
        body = o.currencyDisplay === 'code' || !sym ? o.currency + ' ' + body : sym + body;
      } else if (o.style === 'unit' && o.unit) body += ' ' + o.unit.replace(/-per-/, '/').replace(/^kilobyte$/, 'kB').replace(/^megabyte$/, 'MB').replace(/^gigabyte$/, 'GB').replace(/^second$/, 'sec').replace(/^minute$/, 'min').replace(/^hour$/, 'hr').replace(/^percent$/, '%');
      const sign = o.signDisplay === 'never' ? '' : neg && n !== 0 ? '-' : (o.signDisplay === 'always' || o.signDisplay === 'exceptZero' && n !== 0) ? '+' : '';
      return sign + body;
    }
    formatToParts(v) { return [{ type: 'literal', value: this.format(v) }]; }
    formatRange(a, b) { return this.format(a) + '–' + this.format(b); }
    static supportedLocalesOf(l) { return locales(l); }
  }
  const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
  const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
  class DateTimeFormat {
    constructor(l, o) {
      o = Object.assign({}, o || {});
      const fields = ['weekday', 'era', 'year', 'month', 'day', 'hour', 'minute', 'second', 'fractionalSecondDigits', 'timeZoneName'];
      if (!fields.some(f => o[f] !== undefined) && !o.dateStyle && !o.timeStyle) { o.year = 'numeric'; o.month = 'numeric'; o.day = 'numeric'; }
      if (o.dateStyle === 'full') Object.assign(o, { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' });
      else if (o.dateStyle === 'long') Object.assign(o, { year: 'numeric', month: 'long', day: 'numeric' });
      else if (o.dateStyle === 'medium') Object.assign(o, { year: 'numeric', month: 'short', day: 'numeric' });
      else if (o.dateStyle === 'short') Object.assign(o, { year: '2-digit', month: 'numeric', day: 'numeric' });
      if (o.timeStyle) Object.assign(o, { hour: 'numeric', minute: '2-digit' }, o.timeStyle === 'short' ? {} : { second: '2-digit' });
      const tz = o.timeZone ? String(o.timeZone) : 'UTC';
      if (!/^(utc|gmt|etc\/utc|etc\/gmt)$/i.test(tz)) throw new RangeError('Invalid time zone specified: ' + tz);
      this._o = Object.assign({ locale: LOCALE, calendar: 'gregory', numberingSystem: 'latn', timeZone: 'UTC' }, o, { timeZone: 'UTC' });
      if (this._o.hour !== undefined && this._o.hour12 === undefined && this._o.hourCycle === undefined) this._o.hour12 = true;
      this.format = this.format.bind(this);
    }
    resolvedOptions() { const r = Object.assign({}, this._o); delete r.dateStyle; delete r.timeStyle; return r; }
    formatToParts(v) {
      const d = v === undefined ? new Date() : new Date(typeof v === 'object' ? v.getTime() : +v);
      if (isNaN(d.getTime())) throw new RangeError('Invalid time value');
      const o = this._o, out = [], two = n => String(n).padStart(2, '0');
      const lit = s => out.push({ type: 'literal', value: s });
      const Y = d.getUTCFullYear(), M = d.getUTCMonth(), D = d.getUTCDate();
      const month = o.month === 'long' ? MONTHS[M] : o.month === 'short' ? MONTHS[M].slice(0, 3) : o.month === 'narrow' ? MONTHS[M][0] : o.month === '2-digit' ? two(M + 1) : String(M + 1);
      const day = o.day === '2-digit' ? two(D) : String(D);
      const year = o.year === '2-digit' ? two(Y % 100) : String(Y);
      if (o.weekday) { const w = DAYS[d.getUTCDay()]; out.push({ type: 'weekday', value: o.weekday === 'long' ? w : o.weekday === 'short' ? w.slice(0, 3) : w[0] }); if (o.month || o.day || o.year) lit(', '); }
      const wordy = o.month && /^(long|short|narrow)$/.test(o.month);
      if (wordy) {
        out.push({ type: 'month', value: month });
        if (o.day) { lit(' '); out.push({ type: 'day', value: day }); }
        if (o.year) { lit(o.day ? ', ' : ' '); out.push({ type: 'year', value: year }); }
      } else {
        const ps = [];
        if (o.month) ps.push({ type: 'month', value: month });
        if (o.day) ps.push({ type: 'day', value: day });
        if (o.year) ps.push({ type: 'year', value: year });
        ps.forEach((p, i) => { if (i) lit('/'); out.push(p); });
      }
      if (o.hour !== undefined || o.minute !== undefined || o.second !== undefined) {
        if (out.length) lit(', ');
        const h24 = d.getUTCHours(), h12 = o.hour12 !== false && o.hourCycle !== 'h23' && o.hourCycle !== 'h24';
        if (o.hour !== undefined) { const h = h12 ? (h24 % 12 || 12) : h24; out.push({ type: 'hour', value: o.hour === '2-digit' || !h12 && o.minute !== undefined ? two(h) : String(h) }); }
        if (o.minute !== undefined) { if (o.hour !== undefined) lit(':'); out.push({ type: 'minute', value: o.hour !== undefined || o.minute === '2-digit' ? two(d.getUTCMinutes()) : String(d.getUTCMinutes()) }); }
        if (o.second !== undefined) { lit(':'); out.push({ type: 'second', value: two(d.getUTCSeconds()) }); }
        if (o.fractionalSecondDigits) { lit('.'); out.push({ type: 'fractionalSecond', value: String(d.getUTCMilliseconds()).padStart(3, '0').slice(0, o.fractionalSecondDigits) }); }
        if (o.hour !== undefined && h12) { lit(' '); out.push({ type: 'dayPeriod', value: h24 < 12 ? 'AM' : 'PM' }); }
        if (o.timeZoneName) { lit(' '); out.push({ type: 'timeZoneName', value: 'UTC' }); }
      }
      return out;
    }
    format(v) { return this.formatToParts(v).map(p => p.value).join(''); }
    formatRange(a, b) { return this.format(a) + ' – ' + this.format(b); }
    static supportedLocalesOf(l) { return locales(l); }
  }
  class PluralRules {
    constructor(l, o) { this._type = (o && o.type) || 'cardinal'; }
    select(n) {
      n = Math.abs(+n);
      if (this._type === 'ordinal') { const a = n % 10, b = n % 100; return a === 1 && b !== 11 ? 'one' : a === 2 && b !== 12 ? 'two' : a === 3 && b !== 13 ? 'few' : 'other'; }
      return n === 1 ? 'one' : 'other';
    }
    resolvedOptions() { return { locale: LOCALE, type: this._type, pluralCategories: this._type === 'ordinal' ? ['few', 'one', 'two', 'other'] : ['one', 'other'] }; }
    static supportedLocalesOf(l) { return locales(l); }
  }
  class Collator {
    constructor(l, o) { this._o = Object.assign({ locale: LOCALE, usage: 'sort', sensitivity: 'variant', ignorePunctuation: false, collation: 'default', numeric: false, caseFirst: 'false' }, o || {}); this.compare = this.compare.bind(this); }
    compare(a, b) {
      a = String(a); b = String(b);
      const o = this._o;
      if (o.sensitivity === 'base' || o.sensitivity === 'accent') { a = a.toLowerCase(); b = b.toLowerCase(); }
      if (o.numeric) { const re = /(\d+)|(\D+)/g, x = a.match(re) || [], y = b.match(re) || []; for (let i = 0; i < Math.min(x.length, y.length); i++) { const p = x[i], q = y[i]; const c = /^\d/.test(p) && /^\d/.test(q) ? (+p) - (+q) : p < q ? -1 : p > q ? 1 : 0; if (c) return Math.sign(c); } return Math.sign(x.length - y.length); }
      const al = a.toLowerCase(), bl = b.toLowerCase();
      return al < bl ? -1 : al > bl ? 1 : a < b ? 1 : a > b ? -1 : 0;
    }
    resolvedOptions() { return Object.assign({}, this._o); }
    static supportedLocalesOf(l) { return locales(l); }
  }
  class RelativeTimeFormat {
    constructor(l, o) { this._o = Object.assign({ locale: LOCALE, style: 'long', numeric: 'always', numberingSystem: 'latn' }, o || {}); }
    format(v, unit) {
      v = +v; unit = String(unit).replace(/s$/, '');
      if (!/^(second|minute|hour|day|week|month|quarter|year)$/.test(unit)) throw new RangeError('Invalid unit argument for format() \'' + unit + '\'');
      if (this._o.numeric === 'auto') {
        const words = { day: ['yesterday', 'today', 'tomorrow'], year: ['last year', 'this year', 'next year'], month: ['last month', 'this month', 'next month'], week: ['last week', 'this week', 'next week'] }[unit];
        if (words && (v === -1 || v === 0 || v === 1)) return words[v + 1];
        if (unit === 'second' && v === 0) return 'now';
      }
      const n = Math.abs(v), label = n === 1 ? unit : unit + 's';
      const s = new NumberFormat().format(n) + ' ' + label;
      return v < 0 || Object.is(v, -0) ? s + ' ago' : 'in ' + s;
    }
    formatToParts(v, unit) { return [{ type: 'literal', value: this.format(v, unit) }]; }
    resolvedOptions() { return Object.assign({}, this._o); }
    static supportedLocalesOf(l) { return locales(l); }
  }
  class ListFormat {
    constructor(l, o) { this._o = Object.assign({ locale: LOCALE, type: 'conjunction', style: 'long' }, o || {}); }
    format(list) {
      const a = [...list].map(String), word = this._o.type === 'disjunction' ? 'or' : 'and';
      if (this._o.type === 'unit') return a.join(this._o.style === 'narrow' ? ' ' : ', ');
      return a.length < 3 ? a.join(' ' + word + ' ') : a.slice(0, -1).join(', ') + ', ' + word + ' ' + a[a.length - 1];
    }
    formatToParts(list) { return [{ type: 'literal', value: this.format(list) }]; }
    resolvedOptions() { return Object.assign({}, this._o); }
    static supportedLocalesOf(l) { return locales(l); }
  }
  class Locale {
    constructor(tag, o) {
      const parts = String(tag).replace(/_/g, '-').split('-');
      this.language = parts[0].toLowerCase();
      this.region = (o && o.region) || parts.find((p, i) => i && /^([A-Za-z]{2}|\d{3})$/.test(p));
      if (this.region) this.region = this.region.toUpperCase();
      this.script = parts.find((p, i) => i && /^[A-Za-z]{4}$/.test(p));
      this.baseName = [this.language, this.script, this.region].filter(Boolean).join('-');
      this.calendar = undefined; this.hourCycle = undefined; this.numberingSystem = undefined;
    }
    toString() { return this.baseName; }
    maximize() { return this; }
    minimize() { return this; }
  }
  // NumberFormat, DateTimeFormat and Collator may be called without `new`.
  const callable = cls => { const f = function (l, o) { return new cls(l, o); }; f.prototype = cls.prototype; f.supportedLocalesOf = cls.supportedLocalesOf; Object.defineProperty(f, 'name', { value: cls.name }); return f; };
  const Intl = { NumberFormat: callable(NumberFormat), DateTimeFormat: callable(DateTimeFormat), PluralRules, Collator: callable(Collator), RelativeTimeFormat, ListFormat, Locale,
    getCanonicalLocales: l => (l === undefined ? [] : [].concat(l)).map(x => new Locale(x).baseName),
    supportedValuesOf: k => k === 'timeZone' ? ['UTC'] : k === 'currency' ? ['EUR', 'GBP', 'JPY', 'USD'] : [] };
  // The engine's own toLocaleString leaves numbers ungrouped.
  Object.defineProperty(Number.prototype, 'toLocaleString', { value: function (l, o) { return new NumberFormat(l, o).format(this); }, writable: true, configurable: true });
  Object.defineProperty(String.prototype, 'localeCompare', { value: function (b, l, o) { return new Collator(l, o).compare(this, b); }, writable: true, configurable: true });

  // ---- navigator extras ----
  // Decoding answers follow what the media element and Media Source can play.
  const mediaCapabilities = {
    decodingInfo(cfg) {
      cfg = cfg || {};
      const ok = t => !t || (cfg.type === 'media-source' ? mseSupported(t.contentType || '') : MEDIA_TYPES.test(t.contentType || '') || mseSupported(t.contentType || ''));
      const supported = !!(cfg.video || cfg.audio) && ok(cfg.video) && ok(cfg.audio) && !(cfg.video && cfg.video.width * cfg.video.height > 3840 * 2160);
      const smooth = supported && !(cfg.video && (cfg.video.width * cfg.video.height > 1920 * 1080 || cfg.video.framerate > 60));
      return Promise.resolve({ supported, smooth, powerEfficient: false, keySystemAccess: null, configuration: cfg });
    },
    encodingInfo(cfg) { return Promise.resolve({ supported: false, smooth: false, powerEfficient: false, configuration: cfg }); },
  };
  function sendBeacon(url, data) {
    try { fetch(String(url), { method: 'POST', body: data === undefined ? null : data, keepalive: true, credentials: 'include' }).catch(() => {}); } catch (e) { return false; }
    return true;
  }

  class AbortSignal extends EventTarget {
    constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static abort(reason) { const c = new AbortController(); c.abort(reason); return c.signal; }
    static timeout(ms) { const c = new AbortController(); setTimeout(() => c.abort(domError('The operation timed out.', 'TimeoutError')), ms); return c.signal; }
    static any(list) { const c = new AbortController(); for (const s of list) { if (s.aborted) { c.abort(s.reason); break; } s.addEventListener('abort', () => c.abort(s.reason)); } return c.signal; }
  }
  class AbortController {
    constructor() { this.signal = new AbortSignal(); }
    abort(reason) {
      const s = this.signal;
      if (s.aborted) return;
      s.aborted = true; s.reason = reason === undefined ? domError('signal is aborted without reason', 'AbortError') : reason;
      const ev = new Event('abort');
      if (typeof s.onabort === 'function') s.onabort(ev);
      s.dispatchEvent(ev);
    }
  }
  class Blob {
    constructor(parts, opts) {
      const enc = new TextEncoder(), chunks = [];
      for (const p of parts || []) chunks.push(p instanceof Blob ? p._b : typeof p === 'string' ? enc.encode(p) : p instanceof ArrayBuffer ? new Uint8Array(p) : ArrayBuffer.isView(p) ? new Uint8Array(p.buffer, p.byteOffset, p.byteLength) : enc.encode(String(p)));
      const n = chunks.reduce((a, c) => a + c.length, 0);
      this._b = new Uint8Array(n);
      let at = 0;
      for (const c of chunks) { this._b.set(c, at); at += c.length; }
      this.type = (opts && opts.type) || '';
    }
    get size() { return this._b.length; }
    arrayBuffer() { return Promise.resolve(this._b.slice().buffer); }
    bytes() { return Promise.resolve(this._b.slice()); }
    text() { return Promise.resolve(new TextDecoder().decode(this._b)); }
    slice(a, b, type) { const x = new Blob([], { type }); x._b = this._b.slice(a, b); return x; }
  }
  class File extends Blob { constructor(parts, name, opts) { super(parts, opts); this.name = String(name); this.lastModified = Date.now(); } }
  // Observers: everything counts as on screen and at its laid-out size, once, soon after
  // it is observed (pages use them to start lazy loading and animations).
  // Watched elements are checked against the viewport after layouts (every 100 ms while
  // any are watched): an entry goes out when one first has a box and whenever it moves
  // in or out of view. Pages act only on entries with a real size: YouTube's
  // thumbnails ask for intersectionRect.height > 0 before they set a src, so the old
  // "everything intersects at once, before layout" answer left them empty.
  const ioAll = new Set(), ioSince = new WeakMap();
  let ioTimer = null;
  function ioMargin(m, w, h) {
    const p = String(m || '0px').trim().split(/\s+/).map((v, i) => { const n = parseFloat(v) || 0; return /%$/.test(v) ? n / 100 * (i % 2 ? w : h) : n; });
    const [t, r = t, b = t, l = r] = p;
    return { t, r, b, l };
  }
  function ioSweep() {
    ioTimer = null;
    const vw = view(), W = +vw[0] || 0, Hh = +vw[1] || 0;
    // Before any layout (or without one, as in tests) entries go out at once.
    const de = document.documentElement, laidOut = !!de && de.getBoundingClientRect().height > 0;
    for (const io of ioAll) {
      const m = ioMargin(io.rootMargin, W, Hh);
      const rootR = io.root && io.root.getBoundingClientRect ? io.root.getBoundingClientRect() : { left: 0, top: 0, right: W, bottom: Hh, width: W, height: Hh };
      const out = [];
      for (const [el, was] of io._els) {
        if (!el.isConnected) continue;
        const r = el.getBoundingClientRect();
        // Not laid out yet: wait for a layout (up to a second) before the first entry.
        if (was === undefined && r.width === 0 && r.height === 0 && laidOut && performance.now() - (ioSince.get(el) || 0) < 1000) continue;
        const L = Math.max(r.left, rootR.left - m.l), T = Math.max(r.top, rootR.top - m.t);
        const R = Math.min(r.right, rootR.right + m.r), B = Math.min(r.bottom, rootR.bottom + m.b);
        const iw = Math.max(0, R - L), ih = Math.max(0, B - T);
        const inside = R >= L && B >= T && (iw > 0 || ih > 0 || (r.width === 0 && r.height === 0));
        const area = r.width * r.height;
        const ratio = inside ? (area > 0 ? iw * ih / area : 1) : 0;
        // An element seen at zero size is reported again once it has an area in view.
        const state = inside ? (iw > 0 && ih > 0 ? 2 : 1) : 0;
        if (was !== undefined && was === state) continue;
        io._els.set(el, state);
        const ir = inside ? new DOMRectReadOnly(L, T, iw, ih) : new DOMRectReadOnly(0, 0, 0, 0);
        out.push(new IntersectionObserverEntry({ target: el, isIntersecting: inside, intersectionRatio: ratio, boundingClientRect: r, intersectionRect: ir, rootBounds: rootR, time: performance.now(), isVisible: inside }));
      }
      if (out.length) { try { io._cb(out, io); } catch (e) { log(2, [e]); } }
    }
    if (ioAll.size && !ioTimer) ioTimer = setTimeout(ioSweep, 100);
  }
  // Pages test 'isIntersecting' in IntersectionObserverEntry.prototype; without it
  // YouTube loads a polyfill that measures with documentElement.clientHeight and
  // never sees anything in view.
  class IntersectionObserverEntry {
    constructor(init) { this._i = init || {}; }
    get target() { return this._i.target; }
    get isIntersecting() { return !!this._i.isIntersecting; }
    get intersectionRatio() { return this._i.intersectionRatio || 0; }
    get boundingClientRect() { return this._i.boundingClientRect; }
    get intersectionRect() { return this._i.intersectionRect; }
    get rootBounds() { return this._i.rootBounds; }
    get time() { return this._i.time; }
    get isVisible() { return !!this._i.isVisible; }
  }
  function ioSoon() { if (!ioTimer) ioTimer = setTimeout(ioSweep, 0); }
  class IntersectionObserver {
    constructor(cb, opts) { this._cb = cb; this._els = new Map(); this.root = (opts && opts.root) || null; this.rootMargin = (opts && opts.rootMargin) || '0px'; this.thresholds = [].concat((opts && opts.threshold) || 0); }
    observe(el) {
      if (!el || this._els.has(el)) return;
      this._els.set(el, undefined);
      ioSince.set(el, performance.now());
      ioAll.add(this);
      ioSoon();
    }
    unobserve(el) { this._els.delete(el); if (!this._els.size) ioAll.delete(this); }
    disconnect() { this._els.clear(); ioAll.delete(this); }
    takeRecords() { return []; }
  }
  class ResizeObserver {
    constructor(cb) { this._cb = cb; this._els = new Set(); }
    observe(el) {
      if (!el || this._els.has(el)) return;
      this._els.add(el);
      setTimeout(() => {
        if (!this._els.has(el)) return;
        const r = el.getBoundingClientRect();
        const size = [{ inlineSize: r.width, blockSize: r.height }];
        try { this._cb([{ target: el, contentRect: r, borderBoxSize: size, contentBoxSize: size, devicePixelContentBoxSize: size }], this); } catch (e) { log(2, [e]); }
      }, 0);
    }
    unobserve(el) { this._els.delete(el); }
    disconnect() { this._els.clear(); }
  }
  class MutationObserver {
    constructor(cb) {
      if (typeof cb !== 'function') throw new TypeError("Failed to construct 'MutationObserver': parameter 1 is not of type 'MutationCallback'.");
      this._cb = cb; this._records = [];
    }
    observe(target, opts) {
      if (!(target instanceof Node)) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.");
      const o = Object.assign({}, opts || {});
      if (o.attributeOldValue || o.attributeFilter) { if (o.attributes === undefined) o.attributes = true; }
      if (o.characterDataOldValue && o.characterData === undefined) o.characterData = true;
      if (!o.childList && !o.attributes && !o.characterData) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.");
      if (o.attributeFilter) o.attributeFilter = [...o.attributeFilter].map(String);
      const had = mutationRegs.find(r => r.mo === this && r.target === target);
      if (had) had.o = o; else mutationRegs.push({ mo: this, target, o });
      if (worldWatch) worldWatch(true);
    }
    disconnect() {
      for (let i = mutationRegs.length - 1; i >= 0; i--) if (mutationRegs[i].mo === this) mutationRegs.splice(i, 1);
      this._records = [];
      if (worldWatch && !mutationRegs.length) worldWatch(false);
    }
    takeRecords() { const r = this._records; this._records = []; return r; }
  }
  class PerformanceObserver {
    constructor(cb) { this._cb = cb; }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
    static get supportedEntryTypes() { return []; }
  }
  function Image(width, height) {
    const img = document.createElement('img');
    if (width !== undefined) img.width = width;
    if (height !== undefined) img.height = height;
    return img;
  }
  function Option(text, value, defaultSelected, selected) {
    const o = document.createElement('option');
    if (text !== undefined) o.textContent = text;
    if (value !== undefined) o.setAttribute('value', value);
    if (defaultSelected || selected) o.setAttribute('selected', '');
    return o;
  }
  const crypto = {
    getRandomValues(a) {
      for (let i = 0; i < a.length; i++) a[i] = Math.floor(Math.random() * 4294967296);
      return a;
    },
    randomUUID() {
      const b = crypto.getRandomValues(new Uint8Array(16));
      b[6] = (b[6] & 15) | 64; b[8] = (b[8] & 63) | 128;
      const h = Array.from(b, x => x.toString(16).padStart(2, '0')).join('');
      return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
    },
    subtle: {},
  };
  const CSS = {
    supports(prop, value) {
      const p = value === undefined ? String(prop).replace(/^\(|\)$/g, '').split(':')[0].trim() : String(prop);
      return /^(display|color|background|background-color|margin|padding|border|width|height|position|top|left|right|bottom|font|font-size|font-weight|opacity|transform|transition|animation|flex|gap|grid|z-index|overflow|text-align|line-height|box-shadow|border-radius|--[\w-]+)$/.test(p);
    },
    escape(s) { return String(s).replace(/([^\w-])/g, '\\$1').replace(/^(\d)/, '\\3$1 '); },
  };
  function requestIdleCallback(fn, opts) {
    return addTimer(() => fn({ didTimeout: false, timeRemaining: () => 16 }), 1, [], false);
  }
  const startNs = Date.now();
  // Navigation timing, as if the page arrived when the scripts started.
  const navTiming = { navigationStart: startNs, fetchStart: startNs, domainLookupStart: startNs, domainLookupEnd: startNs, connectStart: startNs, connectEnd: startNs, secureConnectionStart: startNs, requestStart: startNs, responseStart: startNs, responseEnd: startNs, domLoading: startNs, domInteractive: startNs, domContentLoadedEventStart: startNs, domContentLoadedEventEnd: startNs, domComplete: startNs, loadEventStart: startNs, loadEventEnd: startNs, unloadEventStart: 0, unloadEventEnd: 0, redirectStart: 0, redirectEnd: 0 };
  const navEntry = { name: '', entryType: 'navigation', startTime: 0, duration: 0, type: 'navigate', redirectCount: 0, transferSize: 0, encodedBodySize: 0, decodedBodySize: 0, toJSON() { return this; } };
  for (const k of Object.keys(navTiming)) if (navTiming[k]) navEntry[k] = 0;
  const marks = [];
  const performance = {
    now: () => Date.now() - startNs, timeOrigin: startNs, timing: navTiming, navigation: { type: 0, redirectCount: 0 },
    mark(name, o) { const e = { name: String(name), entryType: 'mark', startTime: (o && o.startTime) || performance.now(), duration: 0, detail: (o && o.detail) || null }; marks.push(e); return e; },
    measure(name) { const e = { name: String(name), entryType: 'measure', startTime: 0, duration: performance.now(), detail: null }; marks.push(e); return e; },
    clearMarks() { marks.length = 0; }, clearMeasures() {}, clearResourceTimings() {}, setResourceTimingBufferSize() {},
    getEntries() { return [navEntry, ...marks]; },
    getEntriesByType(t) { return t === 'navigation' ? [navEntry] : marks.filter(m => m.entryType === t); },
    getEntriesByName(n, t) { return marks.filter(m => m.name === n && (!t || m.entryType === t)); },
    toJSON() { return { timeOrigin: startNs }; },
    addEventListener() {}, removeEventListener() {},
    memory: { usedJSHeapSize: 0, totalJSHeapSize: 0, jsHeapSizeLimit: 0 },
  };
  const console = {
    log() { log(0, arguments); }, info() { log(0, arguments); }, debug() { log(0, arguments); },
    warn() { log(1, arguments); }, error() { log(2, arguments); },
    assert(c, ...rest) { if (!c) log(2, ['Assertion failed:', ...rest]); },
    table(x) { log(0, [x]); }, group() {}, groupEnd() {}, time() {}, timeEnd() {}, trace() { log(0, arguments); },
  };

  // Trusted Types: pass-through policy factory (YouTube and other Google apps use
  // trustedTypes.createPolicy for innerHTML, script.src and eval).
  class TrustedHTML { constructor(v) { this._v = String(v); } toString() { return this._v; } toJSON() { return this._v; } }
  class TrustedScript { constructor(v) { this._v = String(v); } toString() { return this._v; } toJSON() { return this._v; } }
  class TrustedScriptURL { constructor(v) { this._v = String(v); } toString() { return this._v; } toJSON() { return this._v; } }
  const trustedTypes = {
    defaultPolicy: null,
    createPolicy(name, rules) {
      rules = rules || {};
      const policy = {
        name: String(name),
        createHTML(input, ...args) {
          const v = typeof rules.createHTML === 'function' ? rules.createHTML(input, ...args) : input;
          return new TrustedHTML(v);
        },
        createScript(input, ...args) {
          const v = typeof rules.createScript === 'function' ? rules.createScript(input, ...args) : input;
          return new TrustedScript(v);
        },
        createScriptURL(input, ...args) {
          const v = typeof rules.createScriptURL === 'function' ? rules.createScriptURL(input, ...args) : input;
          return new TrustedScriptURL(v);
        },
      };
      if (policy.name === 'default' && !trustedTypes.defaultPolicy) trustedTypes.defaultPolicy = policy;
      return policy;
    },
    isHTML(v) { return v instanceof TrustedHTML; },
    isScript(v) { return v instanceof TrustedScript; },
    isScriptURL(v) { return v instanceof TrustedScriptURL; },
    get emptyHTML() { return new TrustedHTML(''); },
    get emptyScript() { return new TrustedScript(''); },
    getAttributeType() { return null; },
    getPropertyType() { return null; },
  };

  const window = globalThis;
  const view = () => H(OP.VIEWPORT).split(',').map(Number);
  // `window instanceof Window`, and Window.prototype for polyfills that patch it.
  class Window extends EventTarget {}
  Object.setPrototypeOf(window, Window.prototype);
  const globals = {
    window, self: window, Window, globalThis: window, document, location, console, performance,
    trustedTypes, TrustedHTML, TrustedScript, TrustedScriptURL,
    navigator: { userAgent: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36', appName: 'Netscape', appCodeName: 'Mozilla', appVersion: '5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36', product: 'Gecko', productSub: '20030107',
      vendor: '', vendorSub: '', language: 'en-US', languages: ['en-US', 'en'], platform: 'SexOS', onLine: true, cookieEnabled: true, doNotTrack: null, globalPrivacyControl: true,
      hardwareConcurrency: 4, maxTouchPoints: 0, pdfViewerEnabled: false, webdriver: false, plugins: [], mimeTypes: [], javaEnabled: () => false,
      mediaCapabilities, sendBeacon, gpu: new GPU(),
      mediaDevices, permissions: { query: permissionQuery } },
    screen: { get width() { return view()[0]; }, get height() { return view()[1]; } },
    history,
    localStorage: lastingStorage(), sessionStorage: storage(), Storage,
    setTimeout: (fn, ms, ...args) => addTimer(fn, ms, args, false),
    setInterval: (fn, ms, ...args) => addTimer(fn, ms, args, true),
    clearTimeout: id => { timers.delete(id); },
    clearInterval: id => { timers.delete(id); },
    requestAnimationFrame: fn => { const id = ++timerSeq; frames.set(id, fn); return id; },
    cancelAnimationFrame: id => { frames.delete(id); },
    queueMicrotask: fn => { Promise.resolve().then(fn); },
    alert: m => log(1, ['alert:', m === undefined ? '' : m]),
    confirm: () => false, prompt: () => null,
    getComputedStyle: el => el.style,
    matchMedia: q => ({ matches: false, media: q, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} }),
    scrollTo() {}, scrollBy() {}, scroll() {}, focus() {}, blur() {},
    Event, UIEvent, MouseEvent, PointerEvent, WheelEvent, FocusEvent, KeyboardEvent, CustomEvent, PromiseRejectionEvent,
    AnimationEvent, TransitionEvent, ErrorEvent, HashChangeEvent, PopStateEvent, PageTransitionEvent, StorageEvent, ProgressEvent,
    BeforeUnloadEvent, SecurityPolicyViolationEvent, FormDataEvent, ToggleEvent, TrackEvent, MediaQueryListEvent,
    DeviceOrientationEvent, DeviceMotionEvent, GamepadEvent, CompositionEvent, TouchEvent, ClipboardEvent, DragEvent, EventTarget, Node, Text, Comment, CDATASection, ProcessingInstruction, CharacterData, Element, HTMLElement,
    HTMLAnchorElement, HTMLImageElement, HTMLInputElement, HTMLButtonElement, HTMLCanvasElement, HTMLTemplateElement,
    HTMLMediaElement, HTMLVideoElement, HTMLAudioElement, Audio, MediaSource, SourceBuffer, SourceBufferList,
    MediaStream, MediaStreamTrack, MediaStreamTrackEvent, MediaDevices, MediaRecorder, BlobEvent, CanvasCaptureMediaStreamTrack, MediaDeviceInfo, InputDeviceInfo, PermissionStatus,
    BaseAudioContext, AudioContext, webkitAudioContext: AudioContext, OfflineAudioContext, OfflineAudioCompletionEvent, AudioNode, AudioParam,
    AudioDestinationNode, AudioScheduledSourceNode, AudioBuffer, AudioBufferSourceNode, AudioListener, GainNode, OscillatorNode, PeriodicWave,
    ConstantSourceNode, BiquadFilterNode, DelayNode, StereoPannerNode, ChannelSplitterNode, ChannelMergerNode, DynamicsCompressorNode,
    AnalyserNode, MediaStreamAudioSourceNode, MediaElementAudioSourceNode, MediaStreamAudioDestinationNode,
    RTCPeerConnection, RTCSessionDescription, RTCIceCandidate, RTCRtpSender, RTCRtpReceiver, RTCRtpTransceiver, RTCDataChannel,
    RTCPeerConnectionIceEvent, RTCPeerConnectionIceErrorEvent, RTCTrackEvent, RTCDataChannelEvent, RTCStatsReport, RTCCertificate,
    webkitRTCPeerConnection: RTCPeerConnection,
    HTMLTextAreaElement, HTMLSelectElement, HTMLOptionElement, HTMLFormElement, HTMLLabelElement, FormData, InputEvent, SubmitEvent,
    Document, DocumentFragment, DOMTokenList, CanvasRenderingContext2D, CanvasGradient, CanvasPattern,
    WebGLRenderingContext, WebGL2RenderingContext, WebGLBuffer, WebGLTexture, WebGLProgram, WebGLShader, WebGLFramebuffer,
    WebGLRenderbuffer, WebGLVertexArrayObject, WebGLUniformLocation, WebGLActiveInfo, WebGLShaderPrecisionFormat,
    WebGLQuery, WebGLSampler, WebGLSync, WebGLTransformFeedback,
    GPU, GPUAdapter, GPUDevice, GPUBuffer, GPUTexture, GPUTextureView, GPUSampler, GPUShaderModule, GPUBindGroup,
    GPUBindGroupLayout, GPUPipelineLayout, GPURenderPipeline, GPUCommandEncoder, GPUCommandBuffer, GPURenderPassEncoder, GPURenderBundleEncoder, GPURenderBundle,
    GPUQueue, GPUCanvasContext, GPUBufferUsage, GPUTextureUsage, GPUShaderStage, GPUMapMode, GPUColorWrite,
    ImageBitmap, createImageBitmap,
    fetch, Request, Response, Headers, ReadableStream, ReadableStreamDefaultReader, ReadableStreamDefaultController,
    WritableStream, WritableStreamDefaultWriter, TransformStream, DecompressionStream, CountQueuingStrategy, ByteLengthQueuingStrategy,
    TextDecoderStream, TextEncoderStream, URL, URLSearchParams, XMLHttpRequest, WebSocket, CloseEvent,
    DOMException, DOMRect, DOMRectReadOnly, Range, Animation, KeyframeEffect, ShadowRoot, HTMLSlotElement, CSSStyleSheet,
    MessageEvent, MessagePort, MessageChannel, BroadcastChannel, postMessage, DOMParser, XMLSerializer, Intl,
    customElements, atob, btoa, TextEncoder, TextDecoder, structuredClone, AbortController, AbortSignal, Blob, File,
    IntersectionObserver, IntersectionObserverEntry, ResizeObserver, MutationObserver, PerformanceObserver, Image, Option, crypto, CSS,
    requestIdleCallback, cancelIdleCallback: id => { timers.delete(id); },
    HTMLDivElement, HTMLSpanElement, HTMLParagraphElement, HTMLHeadingElement,
    HTMLScriptElement, HTMLStyleElement, HTMLLinkElement, HTMLIFrameElement, HTMLUListElement, HTMLOListElement, HTMLLIElement,
    HTMLTableElement, HTMLBodyElement, HTMLHeadElement, HTMLHtmlElement, HTMLMetaElement, HTMLTitleElement, HTMLPictureElement,
    HTMLSourceElement, HTMLDialogElement, SVGElement, SVGSVGElement, SVGGraphicsElement, NodeFilter, TreeWalker, NodeIterator: TreeWalker, FontFace,
    getSelection: () => ({ rangeCount: 0, toString: () => '', removeAllRanges() {}, addRange() {}, getRangeAt() { return null; } }),
    visualViewport: { get width() { return view()[0]; }, get height() { return view()[1]; }, scale: 1, offsetLeft: 0, offsetTop: 0, pageLeft: 0, pageTop: 0, addEventListener() {}, removeEventListener() {} },
    get origin() { return location.origin; }, isSecureContext: true, frameElement: null, opener: null, closed: false,
    devicePixelRatio: 1, scrollX: 0, scrollY: 0, pageXOffset: 0, pageYOffset: 0, name: '',
  };
  for (const k of Object.keys(globals)) {
    Object.defineProperty(window, k, { value: globals[k], writable: true, configurable: true, enumerable: false });
  }
  Object.defineProperty(window, 'innerWidth', { get: () => view()[0], configurable: true });
  Object.defineProperty(window, 'innerHeight', { get: () => view()[1], configurable: true });
  // In a frame, the page around this one is another engine's: a stand-in window.
  Object.defineProperty(window, 'top', { get: () => frameInfo().parent ? remoteWindow(-1) : window, configurable: true });
  Object.defineProperty(window, 'parent', { get: () => frameInfo().parent ? remoteWindow(-1) : window, configurable: true });

  const pressedCodes = new Set();
  const KEY_TYPES = new Set(['keydown', 'keyup', 'keypress']);
  // Rejection notifications are DOM tasks after a complete microtask checkpoint.
  // Only the C-held callback can add records; pending/outstanding state is per VM.
  const pendingRejections = new Map(), outstandingRejections = new WeakMap();
  const pendingGet = Map.prototype.get.bind(pendingRejections), pendingSet = Map.prototype.set.bind(pendingRejections), pendingDelete = Map.prototype.delete.bind(pendingRejections);
  const outstandingHas = WeakMap.prototype.has.bind(outstandingRejections), outstandingSet = WeakMap.prototype.set.bind(outstandingRejections), outstandingDelete = WeakMap.prototype.delete.bind(outstandingRejections);
  const fireNative = EventTarget.prototype._dispatch;
  let rejectionHead = null, rejectionTail = null;
  function rejectionTask(fn) {
    const task = { fn, next: null };
    if (rejectionTail) rejectionTail.next = task; else rejectionHead = task;
    rejectionTail = task;
  }
  function runRejectionTasks() {
    // A separate task source: page clearTimeout IDs cannot erase notifications.
    // Snapshot the tail so deferred jobs/reentrant events run in a later tick.
    const stop = rejectionTail;
    while (rejectionHead) {
      const task = rejectionHead; rejectionHead = task.next;
      if (!rejectionHead) rejectionTail = null;
      if (!checkpointEmpty()) rejectionTask(task.fn); else task.fn();
      if (task === stop) break;
    }
  }
  promiseSetup(function (promise, reason, handled) {
    if (handled) {
      if (pendingGet(promise)) { pendingDelete(promise); return; }
      if (!outstandingHas(promise)) return;
      outstandingDelete(promise);
      rejectionTask(() => { const e = new PromiseRejectionEvent('rejectionhandled', { promise, reason }); markTrusted(e); fireNative.call(window, e); });
      return;
    }
    if (pendingGet(promise) || outstandingHas(promise) || (promiseFlags(promise) & 3)) return;
    const record = { reason }; pendingSet(promise, record);
    rejectionTask(() => {
      if (pendingGet(promise) !== record) return;
      pendingDelete(promise);
      if (promiseFlags(promise) & 3) return;
      const e = new PromiseRejectionEvent('unhandledrejection', { promise, reason, cancelable: true });
      markTrusted(e); const notCanceled = fireNative.call(window, e);
      // A catch attached inside the notification prevents a later handled event.
      if (!(promiseFlags(promise) & 1)) outstandingSet(promise, record);
      if (notCanceled) {
        let text; try { text = reason && reason.stack || nativeString(reason); } catch (_) { text = '<unprintable reason>'; }
        log(2, ['Unhandled promise rejection:', text]);
      }
    });
  });
  // The browser's entry point: one string, fields split by tabs.
  Object.defineProperty(window, '__sx_dispatch', { value: function (msg, detail) {
    try { return dispatch(msg, detail); } finally { flushCanvases(); }
  }, configurable: false, writable: false, enumerable: false });
  // Mouse input: `mouse\tKIND\tNODE\tX\tY\tBUTTON\tBUTTONS\tSTEPS`, X and Y in
  // viewport pixels, NODE the element under the pointer (empty for none). Answers 1
  // when the page cancelled a click or wheel default, and 2 for a cancelled
  // double-click when the click itself was not cancelled.
  const mouse = { over: null, down: null, capture: null, lock: null, x: 0, y: 0, last: 0, lastAt: null, count: 0 };
  function fireMouse(el, type, Kind, init, bubbles) {
    const ev = new Kind(type, Object.assign({}, init, { bubbles: bubbles !== false, cancelable: bubbles !== false }));
    el.dispatchEvent(ev);
    return ev;
  }
  function chain(n) { const out = []; for (; n && n.nodeType === 1; n = n.parentNode) out.push(n); return out; }
  function mouseInput(f) {
    const kind = f[1], x = +f[3], y = +f[4], button = +f[5], buttons = +f[6], steps = +f[7];
    const hit = (f[2] && wrap(f[2])) || document.body || document.documentElement;
    if (!hit) return 0;
    const el = mouse.capture || mouse.lock || hit;
    const init = { clientX: x, clientY: y, button: kind === 'move' ? -1 : button, buttons, movementX: x - mouse.x, movementY: y - mouse.y, pointerId: 1, pointerType: 'mouse', isPrimary: true };
    if (kind !== 'leave') { mouse.x = x; mouse.y = y; }
    if (kind !== 'leave' && hit !== mouse.over) {
      const old = mouse.over, before = chain(old), after = chain(hit);
      if (old) { fireMouse(old, 'pointerout', PointerEvent, Object.assign({}, init, { relatedTarget: hit })); fireMouse(old, 'mouseout', MouseEvent, Object.assign({}, init, { relatedTarget: hit })); }
      for (const n of before) if (!after.includes(n)) { fireMouse(n, 'pointerleave', PointerEvent, init, false); fireMouse(n, 'mouseleave', MouseEvent, init, false); }
      mouse.over = hit;
      fireMouse(hit, 'pointerover', PointerEvent, Object.assign({}, init, { relatedTarget: old })); fireMouse(hit, 'mouseover', MouseEvent, Object.assign({}, init, { relatedTarget: old }));
      for (const n of after.reverse()) if (!before.includes(n)) { fireMouse(n, 'pointerenter', PointerEvent, init, false); fireMouse(n, 'mouseenter', MouseEvent, init, false); }
    }
    switch (kind) {
      case 'move': {
        const p = fireMouse(el, 'pointermove', PointerEvent, init);
        if (!p.defaultPrevented) fireMouse(el, 'mousemove', MouseEvent, init);
        return 0;
      }
      case 'down': {
        mouse.down = el;
        const p = fireMouse(el, 'pointerdown', PointerEvent, init);
        if (p.defaultPrevented) return 1;
        if (fireMouse(el, 'mousedown', MouseEvent, init).defaultPrevented) return 1;
        // Focus moves to the control (or link) pressed, and leaves when it is elsewhere.
        if (button === 0 && !ISOLATED) setFocus(focusable(el));
        return 0;
      }
      case 'up': {
        const p = fireMouse(el, 'pointerup', PointerEvent, init);
        let kept = p.defaultPrevented;
        if (!kept) kept = fireMouse(el, 'mouseup', MouseEvent, init).defaultPrevented;
        const down = mouse.down; mouse.down = null;
        if (!buttons) mouse.capture = null;
        if (!down) return kept ? 1 : 0;
        // A click goes to the nearest element both the press and release were in.
        const target = chain(el).find(n => chain(down).includes(n));
        if (!target) return kept ? 1 : 0;
        if (button === 2) return fireMouse(target, 'contextmenu', MouseEvent, init).defaultPrevented ? 1 : 0;
        if (button !== 0) return fireMouse(target, 'auxclick', MouseEvent, init).defaultPrevented ? 1 : 0;
        const now = performance.now();
        mouse.count = mouse.lastAt === target && now - mouse.last < 500 ? mouse.count + 1 : 1;
        mouse.last = now; mouse.lastAt = target;
        const click = fireMouse(target, 'click', MouseEvent, Object.assign({}, init, { detail: mouse.count }));
        const double = mouse.count === 2 && fireMouse(target, 'dblclick', MouseEvent, Object.assign({}, init, { detail: 2 })).defaultPrevented;
        if (click.defaultPrevented || kept) return 1;
        return double ? 2 : 0;
      }
      case 'wheel': {
        const w = fireMouse(el, 'wheel', WheelEvent, Object.assign({}, init, { button: 0, deltaY: -steps * 100, deltaMode: 0 }));
        return w.defaultPrevented ? 1 : 0;
      }
      case 'leave': {
        const old = mouse.over; mouse.over = null;
        if (old) { fireMouse(old, 'pointerout', PointerEvent, init); fireMouse(old, 'mouseout', MouseEvent, init); for (const n of chain(old)) { fireMouse(n, 'pointerleave', PointerEvent, init, false); fireMouse(n, 'mouseleave', MouseEvent, init, false); } }
        return 0;
      }
    }
    return 0;
  }
  let extEvent = null;
  function dispatch(msg, detail) {
    if (String(msg).startsWith('pictures\n')) { picturesLanded(String(msg).split('\n').slice(1)); return 0; }
    const f = String(msg).split('\t');
    switch (f[0]) {
      case 'mouse': return mouseInput(f);
      case 'history-traverse':
        activeHistoryId = Number(f[1]);
        activeHistoryState = historyStates.has(activeHistoryId) ? structuredClone(historyStates.get(activeHistoryId)) : null;
        window.dispatchEvent(new PopStateEvent('popstate', { state: history.state }));
        return 0;
      case 'history-forget':
        for (const id of f.slice(1)) historyStates.delete(Number(id));
        return 0;
      case 'flush': return 0;
      case 'tick': return runTimers(performance.now());
      case 'next-timer': return nextTimer();
      case 'script-error': report(detail); return 0;
      case 'script-error-muted': log(2, ['Script error.']); notifyError(null, 'Script error.'); return 0;
      case 'fetchstart': fetchStart(+f[1], +f[2]); return 0;
      case 'fetchchunk': fetchChunk(+f[1], +f[2], +f[3]); return 0;
      case 'fetched': fetched(f[1], +f[2], +f[3]); return 0;
      case 'ws': wsEvent(f); return 0;
      case 'media': mediaState(f); return 0;
      case 'video-fullscreen-support': videoFullscreenAvailable = !ISOLATED; return 0;
      case 'video-fullscreen': {
        if (!videoFullscreenAvailable) return 0;
        const before = fullscreenVideo;
        fullscreenVideo = (f[2] && wrap(f[2])) || null;
        if (fullscreenRequest && fullscreenRequest.id === +f[1]) {
          const request = fullscreenRequest;
          fullscreenRequest = null;
          if (f[3] === '1') request.resolve();
          else request.reject(domError('The browser denied video fullscreen.', 'NotAllowedError'));
        }
        if (fullscreenVideo !== before) {
          const target = fullscreenVideo || before;
          fire(target.isConnected ? target : document, 'fullscreenchange');
        }
        return 0;
      }
      case 'mse': mseState(f); return 0;
      case 'capture': captureAnswer(f); return 0;
      case 'capturegone': captureGone(f[1]); return 0;
      case 'capturemute': captureMute(f[1], f[2] === '1'); return 0;
      case 'rtc': rtcEvent(f); return 0;
      case 'audio': audioEvent(f); return 0;
      case 'devicechange': mediaDevices.dispatchEvent(new Event('devicechange')); return 0;
      case 'recorder': recorderEvent(f); return 0;
      // An extension's message or event: `ext\tJSON` (extensions.js).
      case 'ext': return extEvent ? (extEvent(f.slice(1).join('\t')) || 0) : 0;
      // A change another world made to the document (see mutation()).
      case 'mut': mutationFrom(f.slice(1).join('\t')); return 0;
      // A classic script is about to run (its node), or finished (empty).
      // A message from another page: `message\tFROM\tORIGIN\tDATA`, FROM `parent`
      // or the iframe element whose page sent it, DATA as JSON.
      case 'message': {
        const source = f[1] === 'parent' ? remoteWindow(-1) : (wrap(f[1]) && wrap(f[1]).contentWindow);
        let data = null;
        try { data = JSON.parse(f.slice(3).join('\t')); } catch (e) { return 0; }
        window.dispatchEvent(new MessageEvent('message', { data, origin: f[2], source }));
        return 0;
      }
      // An iframe's page loaded (or failed to): its element hears `load`.
      case 'frameload': { const el = wrap(f[1]); if (el) el.dispatchEvent(new Event('load')); return 0; }
      case 'script': document.currentScript = f[1] ? wrap(f[1]) : null; return 0;
      case 'scriptload': { const el = wrap(f[1]); if (el) el.dispatchEvent(new Event('load')); return 0; }
      case 'scriptend': { const el = wrap(f[1]); if (el) setTimeout(() => el.dispatchEvent(new Event(f[2] === '1' ? 'load' : 'error')), 0); return 0; }
      case 'scroll': window.scrollY = window.pageYOffset = +f[1] || 0; return 0;
      case 'resize': window.dispatchEvent(new Event('resize')); return 0;
      case 'click': {
        const el = wrap(f[1]);
        if (!el) return 0;
        const ev = new MouseEvent('click', { bubbles: true, cancelable: true });
        el.dispatchEvent(ev);
        return ev.defaultPrevented ? 1 : 0;
      }
      case 'key': {
        if (!KEY_TYPES.has(f[1])) return 0;
        const code = f[3] || '';
        const repeat = f[1] === 'keydown' && pressedCodes.has(code);
        if (code && f[1] === 'keydown') pressedCodes.add(code);
        if (code && f[1] === 'keyup' && !pressedCodes.delete(code)) return 0;
        const ev = new KeyboardEvent(f[1], { key: f[2] || '', code, repeat, bubbles: true, cancelable: true, ctrlKey: f[4] === '1', shiftKey: f[5] === '1', altKey: f[6] === '1' });
        const target = document._active || document.body || document;
        target.dispatchEvent(ev);
        if (ev.defaultPrevented) return 1;
        // Typing into controls is the page's own world's to do.
        if (ISOLATED) return 0;
        if (f[1] !== 'keydown') return edit.el && edit.el === document._active ? 1 : 0;
        if (edit.el && edit.el === document._active) return editKey(edit.el, ev.key, ev.ctrlKey) ? 1 : 0;
        const a = document._active;
        if (a && a.localName === 'select' && (ev.key === 'ArrowUp' || ev.key === 'ArrowDown')) {
          const n = a.options.length;
          if (n) { a.selectedIndex = Math.max(0, Math.min(n - 1, a.selectedIndex + (ev.key === 'ArrowUp' ? -1 : 1))); fire(a, 'input', InputEvent); fire(a, 'change'); }
          return 1;
        }
        if (a && (ev.key === ' ' || ev.key === 'Enter') && a.localName === 'input' && /^(checkbox|radio|submit|button|reset|image)$/.test(a.type)) { a.click(); return 1; }
        if (a && (ev.key === ' ' || ev.key === 'Enter') && a.localName === 'button') { a.click(); return 1; }
        return 0;
      }
      // Agent control (Kaleidoscope's MCP server) fills a control as the person would:
      // `agent\ttype\tNODE\tSUBMIT\tTEXT` replaces a text field's value (never a
      // password field's), `agent\tselect\tNODE\tOPTION` picks by text or value.
      case 'agent': {
        if (ISOLATED) return 0;
        const el = wrap(f[2]);
        if (!el || el.nodeType !== 1 || disabledControl(el)) return 0;
        if (f[1] === 'type') {
          // Never a password field, whatever it was when the agent looked.
          if (!isText(el) || el.hasAttribute('readonly') || (el.getAttribute('type') || '').trim().toLowerCase() === 'password') return 0;
          const text = f.slice(4).join('\t');
          setFocus(el);
          if (!fire(el, 'beforeinput', InputEvent, { cancelable: true, data: text, inputType: 'insertReplacementText' }).defaultPrevented) {
            H(OP.VALUE, el._id, text);
            edit.caret = Array.from(text).length;
            fire(el, 'input', InputEvent, { data: text, inputType: 'insertReplacementText' });
          }
          showCaret();
          if (f[3] === '1') {
            if (el.value !== edit.start) { edit.start = el.value; fire(el, 'change'); }
            const form = formOf(el);
            if (form) submitForm(form, null, true);
          }
          return 1;
        }
        if (f[1] === 'select') {
          if (el.localName !== 'select') return 0;
          const want = f.slice(3).join('\t').trim();
          const i = el.options.findIndex(o => o.value === want || o.textContent.trim() === want);
          if (i < 0) return 0;
          el.selectedIndex = i;
          fire(el, 'input', InputEvent);
          fire(el, 'change');
          return 1;
        }
        return 0;
      }
      case 'ready': {
        document.readyState = 'interactive';
        document.dispatchEvent(new Event('DOMContentLoaded', { bubbles: true }));
        document.readyState = 'complete';
        window.dispatchEvent(new Event('load'));
        return 0;
      }
    }
    return 0;
  }
  // What extensions.js builds on; it takes this and removes it.
  Object.defineProperty(globalThis, '__sx_ext', { value: { H, report, WORLD, onEvent: f => { extEvent = f; } }, configurable: true });
  // What indexeddb.js (evaluated right after) builds on; it takes this and removes it.
  Object.defineProperty(globalThis, '__sx_idb', { value: { H, OP, domError, addTimer, EventTarget, Event, DOMException, report }, configurable: true });
})();
