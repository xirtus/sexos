use sex_js::{Document, Limits, Script};

fn clock() -> u64 {
    use std::time::Instant;
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn page(html: &str) -> Script<Document> {
    let dom = sex_html::parse::parse(html);
    Script::new(Document::new(dom, "http://example.test/dir/page.html", (410, 330), clock), Limits::default()).expect("engine")
}

fn logs(s: &mut Script<Document>) -> Vec<String> {
    s.page_mut().log.drain(..).map(|(l, t)| format!("{l}:{t}")).collect()
}

#[test]
fn decompression_stream_accepts_split_gzip_and_rejects_corrupt_data() {
    let mut s = page("");
    s.eval(r#"
        async function decode(bytes) {
            const source = new ReadableStream({start(c){
                c.enqueue(bytes.subarray(0, 7)); c.enqueue(bytes.subarray(7)); c.close();
            }});
            return new Response(source.pipeThrough(new DecompressionStream('gzip'))).text();
        }
        (async () => {
            const bytes = new Uint8Array([31, 139, 8, 0, 0, 0, 0, 0, 0, 255, 203, 203, 207, 44, 78, 85, 72, 170, 44, 73, 45, 6, 0, 4, 32, 79, 50, 11, 0, 0, 0]);
            console.log(await decode(bytes));
            bytes[bytes.length-8] ^= 1;
            try { await decode(bytes); } catch (e) { console.log(e.name); }
        })();
    "#, "compression.js").unwrap();
    assert_eq!(logs(&mut s), ["0:noise bytes", "0:TypeError"]);
}

#[test]
fn webgpu_recorded_commands_own_descriptor_values() {
    let mut s = page("");
    s.eval(r#"
        (async () => {
            const device = await (await navigator.gpu.requestAdapter()).requestDevice();
            const module = device.createShaderModule({code: ''});
            const attr = {shaderLocation:0,offset:4,format:'float32'};
            const vertex = {module,entryPoint:'before',buffers:[{arrayStride:8,attributes:[attr]}]};
            const desc = {vertex, fragment:{module, entryPoint:'color', targets:[{format:'rgba8unorm'}]}};
            const pipeline = device.createRenderPipeline(desc);
            const attachment = {view:device.createTexture({size:[1,1],format:'rgba8unorm'}).createView(),
                                clearValue:[1,0,0,1], loadOp:'clear', storeOp:'store'};
            const encoder = device.createCommandEncoder();
            encoder.beginRenderPass({colorAttachments:[attachment]}).end();
            attr.offset = 0; vertex.entryPoint = 'after'; desc.vertex = null; desc.fragment = null;
            attachment.clearValue[0] = 0; attachment.view = null;
            const recorded = encoder.finish()._passes[0].d.colorAttachments[0];
            console.log(pipeline._d.vertex.entryPoint, pipeline._d.vertex.buffers[0].attributes[0].offset,
                        pipeline._d.fragment.entryPoint, !!recorded.view, recorded.clearValue[0]);
        })();
    "#, "recorded-descriptors.js").unwrap();
    assert_eq!(logs(&mut s), ["0:before 4 color true 1"]);
}

#[test]
fn webgpu_offscreen_color_survives_submission_and_canvas_configuration() {
    let mut s = page("<canvas id=screen width=4 height=4></canvas>");
    s.eval(r#"
        (async () => {
            const device = await (await navigator.gpu.requestAdapter()).requestDevice();
            const tex = device.createTexture({size:[8,8,2], mipLevelCount:2, format:'rgba8unorm',
                usage:GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST});
            const module = device.createShaderModule({code:`
                @group(0) @binding(0) var img: texture_2d_array<f32>;
                @vertex fn vert(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
                    var points = array<vec2f,3>(vec2f(-1,-1),vec2f(3,-1),vec2f(-1,3));
                    return vec4f(points[i],0,1);
                }
                @fragment fn green() -> @location(0) vec4f { return vec4f(0,1,0,1); }
                @fragment fn frag(@builtin(position) p: vec4f) -> @location(0) vec4f {
                    if (p.x < 1) { return textureLoad(img,vec2i(0,0),0,0); }
                    if (p.x < 2) { return textureLoad(img,vec2i(1,0),1,1); }
                    if (p.x < 3) { return textureLoad(img,vec2i(0,0),0,1); }
                    return textureLoad(img,vec2i(1,3),1,1);
                }`});
            const flat = device.createRenderPipeline({vertex:{module,entryPoint:'vert'},
                fragment:{module,entryPoint:'green',targets:[{format:'rgba8unorm'}]}});
            const encoder = device.createCommandEncoder();
            for (const [baseMipLevel, color] of [[0,[1,0,0,1]], [1,[1,0,1,1]]]) {
                const view = tex.createView({dimension:'2d', baseMipLevel, mipLevelCount:1, baseArrayLayer:0, arrayLayerCount:1});
                encoder.beginRenderPass({colorAttachments:[{view, loadOp:'clear', clearValue:color, storeOp:'store'}]}).end();
            }
            const view = tex.createView({dimension:'2d',baseMipLevel:1,mipLevelCount:1,baseArrayLayer:1,arrayLayerCount:1});
            const offscreen = encoder.beginRenderPass({colorAttachments:[{view,
                loadOp:'clear', clearValue:[0,0,1,1], storeOp:'store'}]});
            offscreen.setPipeline(flat);
            offscreen.setScissorRect(0,0,4,1);
            offscreen.draw(3); offscreen.end();
            device.queue.submit([encoder.finish()]);
            device.queue.writeTexture({texture:tex,origin:[1,3,1],mipLevel:1},new Uint8Array([255,255,0,255]),{},[1,1]);
            const ctx = document.getElementById('screen').getContext('webgpu');
            ctx.configure({device, format:'rgba8unorm'});
            const pipeline = device.createRenderPipeline({vertex:{module,entryPoint:'vert'},
                fragment:{module,entryPoint:'frag',targets:[{format:'rgba8unorm'}]}});
            const group = device.createBindGroup({layout:pipeline.getBindGroupLayout(0),
                entries:[{binding:0,resource:tex.createView()}]});
            const screen = device.createCommandEncoder();
            const pass = screen.beginRenderPass({colorAttachments:[{view:ctx.getCurrentTexture().createView(),
                loadOp:'clear',clearValue:[1,0,0,1],storeOp:'store'}]});
            pass.setPipeline(pipeline); pass.setBindGroup(0,group); pass.draw(3); pass.end();
            device.queue.submit([screen.finish()]);
            const pixel = new Uint8Array(4), gl = ctx._gl;
            for (let x = 0; x < 4; x++) {
                gl.readPixels(x,1,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
                console.log(pixel.join(','));
            }
        })();
    "#, "offscreen.js").unwrap();
    assert_eq!(logs(&mut s), ["0:255,0,0,255", "0:0,255,0,255", "0:255,0,255,255", "0:255,255,0,255"]);
}

#[test]
fn webgpu_volume_upload_honors_stride_offset_and_layer() {
    let mut s = page("");
    s.eval(r#"
        (async () => {
            const device = await (await navigator.gpu.requestAdapter()).requestDevice();
            const t = device.createTexture({size:[3,2,2], format:'r8unorm', usage:GPUTextureUsage.COPY_DST});
            device.queue.writeTexture({texture:t,origin:[1,0,1]},new Uint8Array([9,1,2,9,9,3,4]),
                {offset:1,bytesPerRow:4},[2,2]);
            console.log(t._levels.get(0).join(','));
        })();
    "#, "volume-upload.js").unwrap();
    assert_eq!(logs(&mut s), ["0:0,0,0,0,0,0,0,1,2,0,3,4"]);
}

#[test]
fn fractional_webgl_target_has_distinct_read_and_draw_bindings() {
    let mut s = page("<canvas id=display></canvas>");
    s.eval(r#"
        const gl = document.getElementById('display').getContext('webgl2');
        const target = gl.createFramebuffer(), texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, texture);
        gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 4.5, 3.2);
        gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, target);
        gl.framebufferTexture2D(gl.DRAW_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
        gl.clearColor(0, 1, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        console.log(gl.getParameter(gl.READ_FRAMEBUFFER_BINDING) === null,
                    gl.getParameter(gl.DRAW_FRAMEBUFFER_BINDING) === target);
        gl.bindFramebuffer(gl.READ_FRAMEBUFFER, target);
        const px = new Uint8Array(4);
        gl.readPixels(3, 2, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
        console.log(px.join(','));
    "#, "render-target.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true true", "0:0,255,0,255"]);
}

#[test]
fn evaluates_and_logs() {
    let mut s = page("<p>hi</p>");
    s.eval("console.log('sum', 1 + 2, {a: [1, 2]}, 0.1 + 0.2)", "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:sum 3 {\"a\":[1,2]} 0.30000000000000004"]);
}

#[test]
fn exceptions_are_reported() {
    let mut s = page("");
    assert_eq!(s.eval("null.x", "bad.js"), Err(sex_js::Error::Thrown));
    let l = logs(&mut s);
    assert!(l[0].starts_with("2:TypeError"), "{l:?}");
    // The engine still works afterwards.
    s.eval("console.log('ok')", "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:ok"]);
}

#[test]
fn stale_thumbnail_response_does_not_fire_an_image_event() {
    let mut s = page("");
    s.eval(r#"
        const img = new Image();
        img.onload = () => console.log('load', img.naturalWidth, img.naturalHeight);
        img.onerror = () => console.log('error');
        img.src = 'previous.webp';
        img.src = 'current.webp';
    "#, "thumbnail.js").unwrap();
    assert_eq!(s.page().picture_asks, ["previous.webp", "current.webp"]);
    s.dispatch("pictures\nprevious.webp\t1\t9\t9").unwrap();
    assert!(logs(&mut s).is_empty());
    s.dispatch("pictures\ncurrent.webp\t1\t120\t90").unwrap();
    assert_eq!(logs(&mut s), ["0:load 120 90"]);
}

#[test]
fn text_node_element_siblings_start_at_the_text_node() {
    let mut s = page("<div id=row>lead<i></i>middle<b></b>tail</div>");
    s.eval(r#"
        const [lead, left, middle, right, tail] = document.getElementById('row').childNodes;
        console.log(lead.previousElementSibling === null, lead.nextElementSibling === left,
                    middle.previousElementSibling === left, middle.nextElementSibling === right,
                    tail.previousElementSibling === right, tail.nextElementSibling === null);
    "#, "siblings.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true true true true true true"]);
}

#[test]
fn reads_and_changes_the_tree() {
    let mut s = page("<div id=a class='x y'><p>one</p><p>two</p></div>");
    s.eval(r#"
        const a = document.getElementById('a');
        console.log(a.tagName, a.children.length, a.querySelectorAll('p').length, a.classList.contains('y'));
        a.querySelector('p').textContent = 'uno';
        const li = document.createElement('span');
        li.id = 'new'; li.textContent = 'tres & <b>';
        a.appendChild(li);
        a.classList.add('z'); a.classList.remove('x');
        a.style.backgroundColor = 'red'; a.style.marginTop = '4px';
        console.log(a.innerHTML);
        console.log(a.getAttribute('class'), a.getAttribute('style'), a.style.marginTop);
        console.log(document.getElementById('new') === li, li.parentNode === a, a.firstElementChild.nextElementSibling.textContent);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), [
        "0:DIV 2 2 true",
        "0:<p>uno</p><p>two</p><span id=\"new\">tres &amp; &lt;b&gt;</span>",
        "0:y z background-color: red; margin-top: 4px 4px",
        "0:true true two",
    ]);
    assert!(s.page().dirty);
}

#[test]
fn inner_html_parses_and_moves() {
    let mut s = page("<ul id=l></ul><div id=d></div>");
    s.eval(r#"
        const l = document.getElementById('l');
        l.innerHTML = '<li>a</li><li class=b>b</li>';
        const d = document.getElementById('d');
        d.appendChild(l.querySelector('.b'));
        console.log(l.children.length, d.innerHTML, document.body.outerHTML);
        const f = document.createDocumentFragment();
        f.append('x', document.createElement('br'));
        d.appendChild(f);
        console.log(d.childNodes.length, d.innerHTML);
        d.remove();
        console.log(document.getElementById('d'), d.isConnected);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), [
        "0:1 <li class=\"b\">b</li> <body><ul id=\"l\"><li>a</li></ul><div id=\"d\"><li class=\"b\">b</li></div></body>",
        "0:3 <li class=\"b\">b</li>x<br>",
        "0:null false",
    ]);
}

#[test]
fn events_bubble_and_handlers_run() {
    let mut s = page("<div id=o onclick=\"console.log('attr', event.type)\"><button id=b>go</button></div>");
    s.eval(r#"
        const b = document.getElementById('b');
        b.addEventListener('click', e => { console.log('button', e.target === b); });
        document.addEventListener('click', e => { console.log('doc', e.currentTarget === document); e.preventDefault(); });
        document.addEventListener('keydown', e => console.log('key', e.key));
        window.addEventListener('load', () => console.log('loaded', document.readyState));
    "#, "t.js").unwrap();
    let b = s.page().dom.descendants(0).into_iter().find(|&n| s.page().dom.attr(n, "id") == Some("b")).unwrap();
    assert!(s.page().dom.activatable(b));
    assert_eq!(s.dispatch(&format!("click\t{b}")).unwrap(), 1);
    assert_eq!(s.dispatch("key\tkeydown\tArrowUp").unwrap(), 0);
    s.dispatch("ready").unwrap();
    assert_eq!(logs(&mut s), ["0:button true", "0:attr click", "0:doc true", "0:key ArrowUp", "0:loaded complete"]);
}

#[test]
fn timers_run_in_order() {
    let mut s = page("");
    s.eval(r#"
        setTimeout(() => console.log('t2'), 2);
        setTimeout(() => console.log('t0'), 0);
        let n = 0; const iv = setInterval(() => { if (++n == 2) clearInterval(iv); console.log('iv', n); }, 1);
        requestAnimationFrame(t => console.log('raf', typeof t));
        Promise.resolve().then(() => console.log('micro'));
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:micro"]);
    let mut waits = 0;
    loop {
        let next = s.dispatch("tick").unwrap();
        if next < 0 { break; }
        std::thread::sleep(std::time::Duration::from_millis(next as u64 + 1));
        waits += 1;
        assert!(waits < 50);
    }
    let l = logs(&mut s);
    assert_eq!(l.iter().filter(|x| x.starts_with("0:iv")).count(), 2, "{l:?}");
    assert!(l.iter().position(|x| x == "0:t0").unwrap() < l.iter().position(|x| x == "0:t2").unwrap());
    assert!(l.contains(&"0:raf number".to_string()));
}

#[test]
fn animation_frame_callbacks_can_cancel_siblings() {
    let mut s = page("");
    s.eval(r#"
        let firstTime;
        requestAnimationFrame(function (time) {
            firstTime = time;
            console.log('first', this === window);
            cancelAnimationFrame(sibling);
            requestAnimationFrame(() => console.log('nested'));
        });
        const sibling = requestAnimationFrame(() => console.log('cancelled'));
        requestAnimationFrame(time => console.log('same time', time === firstTime));
    "#, "frame.js").unwrap();
    assert!(s.dispatch("tick").unwrap() >= 0);
    assert_eq!(logs(&mut s), ["0:first true", "0:same time true"]);
    assert_eq!(s.dispatch("tick").unwrap(), -1);
    assert_eq!(logs(&mut s), ["0:nested"]);
}

#[test]
fn location_and_navigation() {
    let mut s = page("<a id=x href='../other.html'>o</a>");
    s.eval(r#"
        console.log(location.host, location.pathname, document.getElementById('x').href, innerWidth, innerHeight);
        location.href = 'next.html?q=1';
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:example.test /dir/page.html http://example.test/dir/../other.html 410 330"]);
    assert_eq!(s.page().navigate.as_deref(), Some("http://example.test/dir/next.html?q=1"));
}

#[test]
fn runaway_script_is_stopped() {
    let mut s = Script::new(Document::new(sex_html::parse::parse(""), "", (1, 1), clock), Limits { budget_ms: 200, load_budget_ms: 200, ..Limits::default() }).unwrap();
    assert_eq!(s.eval("for(;;){}", "loop.js"), Err(sex_js::Error::Thrown));
    s.eval("console.log('alive')", "t.js").unwrap();
    assert_eq!(logs(&mut s).last().unwrap(), "0:alive");
}

#[test]
fn decoded_image_can_resume_expensive_page_initialization() {
    fn advancing_clock() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NS: AtomicU64 = AtomicU64::new(0);
        NS.fetch_add(1_000_000, Ordering::Relaxed)
    }

    let limits = Limits { budget_ms: 100, load_budget_ms: 1000, ..Limits::default() };
    let doc = Document::new(sex_html::parse::parse(""), "", (8, 8), advancing_clock);
    let mut s = Script::new(doc, limits).unwrap();
    s.eval(r#"
        const texture = new Image();
        texture.src = "texture.png";
        texture.decode().then(() => {
            const end = performance.now() + 220;
            while (performance.now() < end) {
                for (let i = 0; i < 12000; i++) Math.imul(i, i);
            }
            console.log("scene ready");
        });
    "#, "init.js").unwrap();
    s.dispatch("pictures\ntexture.png\t1\t16\t16").unwrap();
    assert!(logs(&mut s).iter().any(|line| line == "0:scene ready"));
}

#[test]
fn webgl_startup_budget_ends_with_first_graphics_callback() {
    fn advancing_clock() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NS: AtomicU64 = AtomicU64::new(0);
        NS.fetch_add(1_000_000, Ordering::Relaxed)
    }
    let limits = Limits { budget_ms: 100, load_budget_ms: 1000, ..Limits::default() };
    let doc = Document::new(sex_html::parse::parse(""), "", (8, 8), advancing_clock);
    let mut s = Script::new(doc, limits).unwrap();
    s.eval(r#"
        const gl = document.createElement('canvas').getContext('webgl');
        function work() {
            const end = performance.now() + 220;
            while (performance.now() < end) {
                for (let i = 0; i < 12000; i++) Math.imul(i, i);
            }
        }
        requestAnimationFrame(() => { gl.clearColor(0, 0, 0, 1); work(); console.log('first'); });
        requestAnimationFrame(() => { work(); console.log('sibling'); });
    "#, "setup.js").unwrap();
    s.dispatch("tick").unwrap();
    let first = logs(&mut s);
    assert!(first.iter().any(|l| l == "0:first"), "{first:?}");
    assert!(first.iter().any(|l| l.contains("interrupted")), "{first:?}");
    assert!(!first.iter().any(|l| l == "0:sibling"));
    s.eval("requestAnimationFrame(() => { gl.clearColor(0, 0, 0, 1); work(); console.log('again'); });", "later.js").unwrap();
    s.dispatch("tick").unwrap();
    let later = logs(&mut s);
    assert!(later.iter().any(|l| l.contains("interrupted")), "{later:?}");
    assert!(!later.iter().any(|l| l == "0:again"));
}

#[test]
fn native_draw_time_has_a_separate_bounded_allowance() {
    use sex_js::{op, Page};
    struct SlowRenderer { doc: Document, now: u64, draw_ns: u64 }
    impl Page for SlowRenderer {
        fn now_ns(&mut self) -> u64 { self.now }
        fn call(&mut self, operation: u32, args: &[&str]) -> Option<String> { self.doc.call(operation, args) }
        fn call_bytes(&mut self, operation: u32, args: &[&[u8]]) -> Option<Vec<u8>> {
            if operation == op::GL { self.now += self.draw_ns; }
            self.doc.call_bytes(operation, args)
        }
    }
    let renderer = SlowRenderer {doc: Document::new(sex_html::parse::parse(""), "", (8, 8), clock), now: 0, draw_ns: 500_000_000};
    let limits = Limits {budget_ms: 20, load_budget_ms: 200, ..Limits::default()};
    let mut s = Script::new(renderer, limits).unwrap();
    s.eval(r#"
        const gl = document.createElement('canvas').getContext('webgl2');
        function draw() {
            gl.clearColor(1, 0, 0, 1);
            gl.getError();
            for (let i = 0; i < 60000; i++) Math.imul(i, i);
            console.log('finished');
        }
        requestAnimationFrame(draw);
    "#, "slow-render.js").unwrap();
    s.dispatch("tick").unwrap();
    assert!(s.page_mut().doc.log.iter().any(|(_, line)| line == "finished"));
    s.page_mut().doc.log.clear();
    s.page_mut().draw_ns = 2_000_000_000;
    s.eval("requestAnimationFrame(draw)", "again.js").unwrap();
    let _ = s.dispatch("tick");
    assert!(s.page_mut().doc.log.iter().any(|(_, line)| line.contains("interrupted")));
    assert!(!s.page_mut().doc.log.iter().any(|(_, line)| line == "finished"));
}

#[test]
fn the_language_works() {
    let mut s = page("");
    s.eval(r#"
        class A { #x = 2; get x() { return this.#x; } }
        const m = new Map([[1, 'a']]);
        const r = /(\d+)-(\d+)/.exec('10-20');
        console.log(new A().x, m.get(1), r[2], [3,1,2].sort().join(), JSON.parse('{"k":[true]}').k[0],
          Math.sqrt(2).toFixed(5), (1234.5678).toFixed(2), parseFloat('3.25e2'), 2 ** 10, BigInt(2) ** 64n,
          'é'.normalize('NFD').length, new Date(0).toISOString());
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:2 a 20 1,2,3 true 1.41421 1234.57 325 1024 18446744073709551616 2 1970-01-01T00:00:00.000Z"]);
}

#[test]
fn map_keys_keep_their_identity() {
    // The guest's Map hash mixes every key (quickjs-map-hash.patch); equal keys must
    // still meet, across resizes and deletes.
    let mut s = page("");
    s.eval(r#"
        const m = new Map(), objs = [], ws = new WeakMap();
        for (let i = 0; i < 5000; i++) { m.set(i, i); m.set('k' + i, -i); const o = {}; objs.push(o); m.set(o, i); ws.set(o, i * 2); }
        for (let i = 0; i < 5000; i += 2) { m.delete(i); m.delete(objs[i]); }
        let ok = true;
        for (let i = 0; i < 5000; i++) {
            if (m.get(i) !== (i % 2 ? i : undefined) || m.get(i + 0.0) !== m.get(i) || m.get('k' + i) !== -i) ok = false;
            if (m.get(objs[i]) !== (i % 2 ? i : undefined) || ws.get(objs[i]) !== i * 2 || m.get({}) !== undefined) ok = false;
        }
        m.set(-0, 'z'); m.set(NaN, 'n'); m.set(1.5, 'f'); m.set(2n ** 70n, 'b');
        console.log(ok, m.size, m.get(0), m.get(+0), m.get(0 / 0), m.get(3 / 2), m.get(2n ** 70n), new Set([1, 1.0, '1', NaN, NaN]).size);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true 10004 z z n f b 3"]);
}

#[derive(Default)]
struct Raw(Vec<String>);
impl sex_js::Page for Raw {
    fn call(&mut self, op: u32, args: &[&str]) -> Option<String> { if op == 1 { self.0.push(args.join("|")); } None }
    fn now_ns(&mut self) -> u64 { clock() }
}
#[test]
fn prelude_loads() {
    let wasm = sex_js::QUICKJS_WASM;
    let r = Script::with_engine(wasm, Raw::default(), Limits::default());
    if let Err(e) = r { panic!("{e:?}"); }
}

#[test]
fn startup_time() {
    let t = std::time::Instant::now();
    let _s = page("");
    eprintln!("STARTUP {:?}", t.elapsed());
}

#[test]
fn onclick_property_makes_clickable() {
    let mut s = page("<div id=d>x</div>");
    s.eval("const d = document.getElementById('d'); d.onclick = () => console.log('hit');", "t.js").unwrap();
    let d = s.page().dom.descendants(0).into_iter().find(|&n| s.page().dom.attr(n, "id") == Some("d")).unwrap();
    assert!(s.page().dom.activatable(d));
    s.dispatch(&format!("click\t{d}")).unwrap();
    assert_eq!(logs(&mut s), ["0:hit"]);
}

#[test]
fn canvas_commands_are_queued() {
    let mut s = page("<canvas id=c width=20 height=10></canvas>");
    s.eval(r#"
        const ctx = document.getElementById('c').getContext('2d');
        console.log(ctx === document.getElementById('c').getContext('2d'), document.getElementById('c').getContext('webgl'));
        ctx.fillStyle = 'red'; ctx.fillRect(0, 0, 5, NaN); ctx.fillRect(1, 2, 3, 4);
        console.log(ctx.fillStyle, ctx.measureText('abcd').width > 0);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true null", "0:red true"], "a 2d canvas has no webgl context");
    let q = &s.page().canvas_queue;
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].1, "fs\u{1f}c\u{1f}red\u{1e}fr\u{1f}1\u{1f}2\u{1f}3\u{1f}4");
}

#[test]
fn canvas_gradient_stops_and_resizes_reach_the_queue() {
    let mut s = page("<canvas id=c width=20 height=10></canvas>");
    s.eval(r#"
        const c = document.getElementById('c'), ctx = c.getContext('2d');
        const g = ctx.createLinearGradient(0, 0, 10, 0);
        ctx.fillStyle = g; g.addColorStop(0, 'red'); ctx.fillRect(0, 0, 1, 1);
        ctx.fillRect(0, 0, 2, 2);
        ctx.lineWidth = 3; c.width = c.width;
        console.log(ctx.lineWidth, ctx.fillStyle);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:1 #000000"]);
    let q = &s.page().canvas_queue;
    let cmds: Vec<&str> = q[0].1.split('\u{1e}').collect();
    assert_eq!(cmds, [
        "fs\u{1f}l\u{1f}0\u{1f}0\u{1f}10\u{1f}0\u{1f}0",
        "fs\u{1f}l\u{1f}0\u{1f}0\u{1f}10\u{1f}0\u{1f}1\u{1f}0\u{1f}red",
        "fr\u{1f}0\u{1f}0\u{1f}1\u{1f}1",
        "fr\u{1f}0\u{1f}0\u{1f}2\u{1f}2",
        "lw\u{1f}3",
        "sz\u{1f}20\u{1f}10",
    ]);
}

#[test]
fn webgl_draws_a_triangle_from_js() {
    let mut s = page("<canvas id=c width=8 height=8></canvas>");
    s.eval(r#"
        const gl = document.getElementById('c').getContext('webgl');
        const sh = (t, src) => { const x = gl.createShader(t); gl.shaderSource(x, src); gl.compileShader(x);
            if (!gl.getShaderParameter(x, gl.COMPILE_STATUS)) console.log('shader', gl.getShaderInfoLog(x)); return x; };
        const p = gl.createProgram();
        gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 pos; varying vec2 v; void main() { v = pos; gl_Position = vec4(pos, 0.0, 1.0); }'));
        gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; uniform vec4 tint; varying vec2 v; void main() { gl_FragColor = tint; }'));
        gl.linkProgram(p);
        console.log(gl.getProgramParameter(p, gl.LINK_STATUS), gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS), gl.getAttribLocation(p, 'pos'));
        gl.useProgram(p);
        gl.uniform4f(gl.getUniformLocation(p, 'tint'), 0, 1, 0, 1);
        const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
        gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        const px = new Uint8Array(4); gl.readPixels(3, 3, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
        console.log(Array.from(px).join(','), gl.getError(), gl.getParameter(gl.VERSION));
    "#, "t.js").unwrap();
    let l = logs(&mut s);
    assert_eq!(l[0], "0:true 1 0");
    assert!(l[1].starts_with("0:0,255,0,255 0 WebGL 1.0"), "{l:?}");
}

#[test]
fn webgl_page_picture_is_in_the_texture_before_the_next_draw() {
    let mut s = page("<img id=p src=pic.png><canvas id=c width=4 height=4></canvas>");
    s.page_mut().pictures.push(("pic.png".into(), std::rc::Rc::new(sex_image::Image { width: 1, height: 1, pixels: vec![0xFF20_4060] })));
    s.eval(r#"
        const gl = document.getElementById('c').getContext('webgl');
        const sh = (t, src) => { const x = gl.createShader(t); gl.shaderSource(x, src); gl.compileShader(x); return x; };
        const p = gl.createProgram();
        gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 pos; void main() { gl_Position = vec4(pos, 0.0, 1.0); }'));
        gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; uniform sampler2D t; void main() { gl_FragColor = texture2D(t, vec2(0.5)); }'));
        gl.linkProgram(p); gl.useProgram(p);
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
        gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, document.getElementById('p'));
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        const px = new Uint8Array(4); gl.readPixels(1, 1, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
        console.log(Array.from(px).join(','));
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:32,64,96,255"]);
}

#[test]
fn mouse_events_reach_the_element_under_the_pointer() {
    let mut s = page("<body><div id=a><canvas id=c></canvas></div><p id=p>x</p></body>");
    s.eval(r#"
        const c = document.getElementById('c'), log = [];
        for (const t of ['pointerdown', 'mousedown', 'mouseup', 'click', 'dblclick', 'mouseover', 'mouseenter', 'mousemove', 'wheel', 'contextmenu', 'mouseleave'])
          c.addEventListener(t, e => log.push(t + ':' + e.clientX + ',' + e.clientY + ',' + e.button + ',' + e.buttons + (t === 'wheel' ? ',' + e.deltaY : '') + (t === 'click' ? ',' + e.offsetX + ',' + e.offsetY : '')));
        document.getElementById('a').addEventListener('click', e => log.push('bubbled'));
        document.getElementById('p').addEventListener('click', e => e.preventDefault());
        window.done = () => console.log(log.join(' '));
    "#, "t.js").unwrap();
    let id = |s: &mut Script<Document>, q: &str| { s.eval(&format!("console.log(document.getElementById('{q}')._id)"), "id.js").unwrap(); logs(s).pop().unwrap()[2..].to_string() };
    let (c, p) = (id(&mut s, "c"), id(&mut s, "p"));
    // The canvas is laid out at (10, 20) 100 by 50: hit testing finds it, not its parent.
    let (cn, pn): (usize, usize) = (c.parse().unwrap(), p.parse().unwrap());
    let doc = s.page_mut();
    doc.rects = vec![None; doc.dom.nodes.len()];
    let parent = doc.dom.nodes[cn].parent.unwrap();
    doc.rects[parent] = Some((0, 0, 410, 80));
    doc.rects[cn] = Some((10, 20, 100, 50));
    doc.rects[pn] = Some((0, 80, 410, 20));
    assert_eq!(doc.node_at(15, 25), Some(cn));
    assert_eq!(doc.node_at(5, 5), Some(parent));
    assert_eq!(doc.node_at(5, 90), Some(pn));
    assert_eq!(doc.node_at(500, 500), None);
    for m in ["move\t{c}\t15\t25\t0\t0\t0", "down\t{c}\t15\t25\t0\t1\t0", "up\t{c}\t15\t25\t0\t0\t0", "down\t{c}\t15\t25\t0\t1\t0", "up\t{c}\t16\t25\t0\t0\t0",
              "wheel\t{c}\t15\t25\t0\t0\t-2", "down\t{c}\t15\t25\t2\t2\t0", "up\t{c}\t15\t25\t2\t0\t0", "leave\t\t-1\t-1\t0\t0\t0"] {
        assert_eq!(s.dispatch(&format!("mouse\t{}", m.replace("{c}", &c))).unwrap(), 0, "{m}");
    }
    // A cancelled click answers 1, so the browser won't follow a link there.
    assert_eq!(s.dispatch(&format!("mouse\tdown\t{p}\t5\t90\t0\t1\t0")).unwrap(), 0);
    assert_eq!(s.dispatch(&format!("mouse\tup\t{p}\t5\t90\t0\t0\t0")).unwrap(), 1);
    s.eval("done(); console.log(document.elementFromPoint(15, 25) === document.getElementById('c'))", "t.js").unwrap();
    let l = logs(&mut s);
    assert_eq!(l[0], "0:mouseover:15,25,-1,0 mouseenter:15,25,-1,0 mousemove:15,25,-1,0 pointerdown:15,25,0,1 mousedown:15,25,0,1 mouseup:15,25,0,0 click:15,25,0,0,5,5 bubbled \
pointerdown:15,25,0,1 mousedown:15,25,0,1 mouseup:16,25,0,0 click:16,25,0,0,6,5 bubbled dblclick:16,25,0,0 wheel:15,25,0,0,200 \
pointerdown:15,25,2,2 mousedown:15,25,2,2 mouseup:15,25,2,0 contextmenu:15,25,2,0 mouseleave:-1,-1,0,0");
    assert_eq!(l[1], "0:true");
}

#[test]
fn fetch_init_xhr_and_cookies() {
    let mut s = page("<p>x</p>");
    // The page is http://example.test/dir/page.html; cookies are shared with the browser.
    let jar = std::rc::Rc::new(std::cell::RefCell::new(sex_fetch::Jar::new()));
    let url = sex_fetch::Url::parse("http://example.test/dir/page.html").unwrap();
    jar.borrow_mut().store(&url, "sid=1; Path=/; HttpOnly", 100);
    jar.borrow_mut().store(&url, "pref=dark; Path=/", 100);
    s.page_mut().cookies = Some(jar.clone());
    s.page_mut().wall = || 200;
    s.eval(r#"
        console.log(document.cookie);
        document.cookie = 'seen=yes; path=/';
        document.cookie = 'sid=stolen; path=/';
        console.log(document.cookie);
        fetch('/youtubei/v1/player', { method: 'post', headers: { 'Content-Type': 'application/json', 'X-Goog-Api-Format-Version': '2' }, body: JSON.stringify({ videoId: 'abc' }) })
          .then(r => r.json().then(j => console.log('fetch', r.status, r.headers.get('content-type'), r.url, j.ok)));
        const x = new XMLHttpRequest();
        x.open('GET', 'data.bin');
        x.responseType = 'arraybuffer';
        x.setRequestHeader('Range', 'bytes=0-3');
        const states = [];
        x.onreadystatechange = () => states.push(x.readyState);
        x.onload = () => console.log('xhr', x.status, x.getResponseHeader('Content-Range'), new Uint8Array(x.response).join(','), states.join(''));
        x.send();
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:pref=dark", "0:pref=dark; seen=yes"]);
    assert_eq!(jar.borrow().header(&url, 200).unwrap(), "sid=1; pref=dark; seen=yes", "scripts can't replace HttpOnly cookies");
    let asked = std::mem::take(&mut s.page_mut().fetches);
    assert_eq!(asked.len(), 2);
    assert_eq!((asked[0].url.as_str(), asked[0].method.as_str()), ("/youtubei/v1/player", "POST"));
    assert_eq!(asked[0].header_pairs(), [("content-type", "application/json"), ("x-goog-api-format-version", "2")]);
    assert_eq!(asked[0].body, br#"{"videoId":"abc"}"#);
    assert_eq!((asked[1].url.as_str(), asked[1].method.as_str(), asked[1].header_pairs()), ("data.bin", "GET", vec![("range", "bytes=0-3")]));
    s.page_mut().keep_head(asked[0].id, "http://example.test/youtubei/v1/player", "content-type: application/json\r\n");
    s.page_mut().keep_body(asked[0].id, 200, br#"{"ok":true}"#.to_vec());
    s.dispatch(&format!("fetched\t{}\t200\t11", asked[0].id)).unwrap();
    s.page_mut().keep_head(asked[1].id, "http://example.test/dir/data.bin", "content-range: bytes 0-3/10\r\n");
    s.page_mut().keep_body(asked[1].id, 206, vec![1, 2, 3, 4]);
    s.dispatch(&format!("fetched\t{}\t206\t4", asked[1].id)).unwrap();
    s.dispatch("flush").unwrap();
    assert_eq!(logs(&mut s), ["0:fetch 200 application/json http://example.test/youtubei/v1/player true", "0:xhr 206 bytes 0-3/10 1,2,3,4 234"]);
}

#[test]
fn forms_take_typing_clicks_and_submit() {
    let mut s = page("<body><form id=f action=search><label id=l>Find <input id=q name=q value=old></label>\
        <input type=checkbox id=c name=c><input type=radio name=r value=a id=ra checked><input type=radio name=r value=b id=rb>\
        <select id=s name=s><option>x</option><option value=yy>y</option></select><textarea id=t name=t>hi</textarea>\
        <button id=b>Go</button></form></body>");
    s.eval(r#"
        const $ = id => document.getElementById(id), log = [];
        $('q').addEventListener('input', e => log.push('input:' + e.data));
        $('q').addEventListener('change', () => log.push('change'));
        $('c').addEventListener('change', () => log.push('c:' + $('c').checked));
        $('f').addEventListener('submit', e => log.push('submit:' + (e.submitter ? e.submitter.id : '-')));
        window.id = el => el._id;
    "#, "t.js").unwrap();
    let id = |s: &mut Script<Document>, q: &str| { s.eval(&format!("console.log(id(document.getElementById('{q}')))"), "id.js").unwrap(); logs(s).pop().unwrap()[2..].to_string() };
    let q = id(&mut s, "q");
    // Pressing the field focuses it with the caret at the end; typing edits the value.
    s.dispatch(&format!("mouse\tdown\t{q}\t5\t5\t0\t1\t0")).unwrap();
    s.dispatch(&format!("mouse\tup\t{q}\t5\t5\t0\t0\t0")).unwrap();
    let qn: usize = q.parse().unwrap();
    assert_eq!(s.page_mut().dom.caret, Some((qn, 3)));
    for k in ["Backspace", "ArrowLeft", "X", "End", "!"] {
        assert_eq!(s.dispatch(&format!("key\tkeydown\t{k}\t\t0")).unwrap(), 1, "{k}");
    }
    assert_eq!(s.page_mut().dom.control_value(qn), "oXl!");
    assert_eq!(s.page_mut().dom.caret, Some((qn, 4)));
    // The value attribute stays the default.
    s.eval("console.log($('q').value, $('q').defaultValue, $('q').getAttribute('value'))", "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:oXl! old old"]);
    // Checkbox, radio, select and label clicks.
    s.eval("$('c').click(); $('rb').click(); $('s').click(); console.log($('c').checked, $('ra').checked, $('rb').checked, $('s').value)", "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true false true yy"]);
    // Enter in a text field submits the form as a GET to its action.
    s.eval("$('q').focus()", "t.js").unwrap();
    assert_eq!(s.dispatch("key\tkeydown\tEnter\t\t0").unwrap(), 1);
    assert_eq!(s.page_mut().navigate.take().as_deref(), Some("http://example.test/dir/search?q=oXl%21&c=on&r=b&s=yy&t=hi"));
    // So does the submit button, which is sent too when it has a name; FormData sees the same.
    s.eval("$('b').setAttribute('name', 'go'); $('b').click(); console.log([...new FormData($('f'))].length, log.join(' '))", "t.js").unwrap();
    assert_eq!(s.page_mut().navigate.take().as_deref(), Some("http://example.test/dir/search?q=oXl%21&c=on&r=b&s=yy&t=hi&go="));
    assert_eq!(logs(&mut s), ["0:5 input:null input:X input:! c:true change submit:- submit:b"]);
    // Blurring clears the caret; reset restores defaults.
    s.eval("$('q').blur(); $('f').reset(); console.log($('q').value, $('t').value)", "t.js").unwrap();
    assert_eq!(s.page_mut().dom.caret, None);
    assert_eq!(logs(&mut s), ["0:old hi"]);
}

#[test]
fn closure_cells_survive_reuse_and_cycle_collection() {
    let limits = Limits { heap_bytes: 8 << 20, ..Limits::default() };
    let mut script = Script::new(Document::new(sex_html::parse::parse(""), "", (1, 1), clock), limits).unwrap();
    script.eval(r#"
        function make(seed) {
            let value = seed;
            const cycle = { read: () => [value, cycle] };
            return [() => ++value, cycle.read];
        }
        const [increment, retained] = make(42);
        for (let i = 0; i < 20000; ++i) {
            const [next, read] = make(i);
            if (next() !== i + 1 || read()[0] !== i + 1) throw Error('stale capture');
        }
        console.log(increment(), retained()[0], retained()[1].read === retained);
    "#, "closure-gc.js").unwrap();
    assert_eq!(logs(&mut script), ["0:43 43 true"]);
}

#[test]
fn running_out_of_script_heap_says_so() {
    let dom = sex_html::parse::parse("<p>x</p>");
    let limits = Limits { memory_bytes: 64 << 20, heap_bytes: 8 << 20, ..Limits::default() };
    let mut s = Script::new(Document::new(dom, "http://example.test/", (410, 330), clock), limits).expect("engine");
    let _ = s.eval("const keep = []; for (;;) keep.push(new Array(100000).fill(1.5));", "big.js");
    let l = logs(&mut s);
    assert!(l.iter().any(|m| m.contains("out of memory")), "{l:?}");
    // The engine still works afterwards.
    s.eval("keep.length = 0; console.log('ok')", "t.js").unwrap();
}

#[test]
fn form_reset_restores_checkboxes_and_radios() {
    let mut s = page("<form id=f><input type=checkbox id=c checked><input type=radio name=r id=a checked><input type=radio name=r id=b></form>");
    s.eval("const $ = id => document.getElementById(id); $('c').click(); $('b').click(); \
console.log($('c').checked, $('a').checked, $('b').checked, $('c').defaultChecked); $('f').reset(); \
console.log($('c').checked, $('a').checked, $('b').checked)", "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:false false true true", "0:true true false"]);
}

#[test]
fn clicking_inside_a_button_submits() {
    let mut s = page("<form id=f action=go><input name=q value=x><button><span id=s>Go</span></button></form>");
    s.eval("let t; document.getElementById('f').addEventListener('submit', e => { t = e.submitter.localName; e.preventDefault(); }); \
document.getElementById('s').click(); console.log(t)", "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:button"]);
}

#[test]
fn form_post_navigates_with_its_body() {
    let mut s = page("<form id=f method=post action='/login#done'><input name=user value='a b'><input name=pw value='x&y'></form>");
    s.eval("document.getElementById('f').submit()", "t.js").unwrap();
    let d = s.page_mut();
    assert_eq!(d.navigate.as_deref(), Some("http://example.test/login#done"));
    assert_eq!(d.navigate_post.as_deref(), Some("user=a+b&pw=x%26y"));
}

/// Loads a module graph the way the browser does: ask what is missing, supply it, repeat.
fn run_module(s: &mut Script<Document>, src: &str, name: &str, files: &[(&str, &str)]) -> Result<(), sex_js::Error> {
    for _ in 0..8 {
        let need = s.module_needs(src, name).unwrap();
        if need.is_empty() { break; }
        for url in need {
            let body = files.iter().find(|f| f.0 == url).map(|f| f.1).unwrap_or_else(|| panic!("asked for {url}"));
            s.page_mut().modules.insert(url, body.to_string());
        }
    }
    s.eval_module(src, name)
}

#[test]
fn module_scripts_import_their_graph() {
    let mut s = page("<p>hi</p>");
    let files = [
        ("http://example.test/dir/a.js", "import { b } from './sub/b.js'; export const a = 'A' + b;"),
        ("http://example.test/dir/sub/b.js", "import * as c from '/c.js'; export const b = 'B' + c.default + import.meta.url.length;"),
        ("http://example.test/c.js", "export default 'C';"),
    ];
    run_module(&mut s, "import { a } from './a.js'; console.log(a); console.log(typeof window, this === undefined);", "http://example.test/dir/page.html#module1", &files).unwrap();
    assert_eq!(logs(&mut s), ["0:ABC32", "0:object true"]);
    // A second module script shares the loaded modules; a missing one is an error, not a crash.
    run_module(&mut s, "import { b } from './sub/b.js'; console.log('again', b);", "http://example.test/dir/page.html#module2", &files).unwrap();
    assert_eq!(logs(&mut s), ["0:again BC32"]);
    assert_eq!(s.eval_module("import x from './nope.js';", "http://example.test/dir/page.html#module3"), Err(sex_js::Error::Thrown));
    let l = logs(&mut s);
    assert!(l[0].contains("could not load module"), "{l:?}");
    // Top-level await and errors thrown while a module runs reach the log.
    s.eval_module("await null; throw new TypeError('late');", "http://example.test/m4").unwrap_err();
    let l = logs(&mut s);
    assert!(l[0].starts_with("2:TypeError: late"), "{l:?}");
}

#[test]
fn dynamic_import_waits_for_its_module() {
    let mut s = page("<p>hi</p>");
    // From a classic script: the import waits until the host gives the module (and its own imports).
    s.eval("import('./lazy.js').then(m => console.log('lazy', m.x), e => console.log('failed', e.message));", "http://example.test/dir/page.html#script1").unwrap();
    assert!(logs(&mut s).is_empty());
    assert_eq!(s.modules_wanted(), ["http://example.test/dir/lazy.js"]);
    s.page_mut().modules.insert("http://example.test/dir/lazy.js".into(), "import { y } from './y.js'; export const x = 'X' + y;".into());
    assert_eq!(s.modules_ready().unwrap(), 1);
    assert_eq!(s.modules_wanted(), ["http://example.test/dir/y.js"]);
    s.page_mut().modules.insert("http://example.test/dir/y.js".into(), "export const y = 'Y';".into());
    assert_eq!(s.modules_ready().unwrap(), 0);
    assert_eq!(logs(&mut s), ["0:lazy XY"]);
    // Loaded already: it runs at once. A fragment shares the source. A failed fetch is an error.
    s.eval("import('./lazy.js#again').then(m => console.log('again', m.x));", "http://example.test/dir/page.html#script2").unwrap();
    assert_eq!(logs(&mut s), ["0:again XY"]);
    s.eval("import('/gone.js').then(m => console.log('ok'), e => console.log('failed', e.name));", "http://example.test/dir/page.html#script3").unwrap();
    assert_eq!(s.modules_wanted(), ["http://example.test/gone.js"]);
    s.page_mut().modules.insert("http://example.test/gone.js".into(), sex_js::document::failed_module("http://example.test/gone.js"));
    s.modules_ready().unwrap();
    assert_eq!(logs(&mut s), ["0:failed TypeError"]);
    // An entry module knows its own address.
    s.eval_module("console.log(import.meta.url, new URL('./img.png', import.meta.url).href);", "http://example.test/dir/app.js").unwrap();
    assert_eq!(logs(&mut s), ["0:http://example.test/dir/app.js http://example.test/dir/img.png"]);
}

#[test]
fn defining_a_custom_element_upgrades_the_same_object() {
    let mut s = page("<x-late id=x></x-late>");
    s.eval(r#"
        const el = document.getElementById('x'); el.mine = 1;
        el.addEventListener('ping', () => console.log('heard'));
        customElements.define('x-late', class extends HTMLElement { constructor() { super(); this.made = true; } hi() { return 'hi'; } });
        console.log(document.getElementById('x') === el, el.mine, el.made, el.hi());
        el.dispatchEvent(new Event('ping'));
    "#, "t").unwrap();
    assert_eq!(logs(&mut s), ["0:true 1 true hi", "0:heard"]);
}

#[test]
fn old_dom_apis_are_there() {
    let mut s = page("<div id=a><p>one</p><!-- note --><p>two</p></div>");
    s.eval(r#"
        const w = document.createTreeWalker(document.getElementById('a'), NodeFilter.SHOW_ELEMENT);
        const seen = []; while (w.nextNode()) seen.push(w.currentNode.tagName);
        console.log(seen.join(','));
        const e = document.createEvent('CustomEvent'); e.initCustomEvent('hey', true, true, 5);
        document.addEventListener('hey', ev => console.log('hey', ev.detail, ev.bubbles));
        document.dispatchEvent(e);
        const d = document.implementation.createHTMLDocument('');
        d.body.innerHTML = '<form></form><form></form>';
        console.log(d.body.childNodes.length, document.querySelectorAll('form').length);
        const u = new URL('/x.js', document.baseURI); u.hash = 'r=1'; console.log(u.href, URL.canParse('nope'));
        const c = document.createComment('hidden'); document.body.appendChild(c);
        console.log(c.nodeType, c.data, document.body.textContent.includes('hidden'), typeof Comment, document.fonts.status, window instanceof Window && window instanceof EventTarget);
    "#, "t").unwrap();
    assert_eq!(logs(&mut s), ["0:P,P", "0:hey 5 true", "0:2 0", "0:http://example.test/x.js#r=1 false", "0:8 hidden false function loaded true"]);
}

#[test]
fn decodes_large_binary_data_url_and_checks_padding() {
    let mut s = page("");
    s.eval(r#"
        const unit = 'AP+A', count = 131072;
        fetch('data:application/octet-stream;base64,' + unit.repeat(count) + '%2Fw%3D%3D')
            .then(r => r.bytes()).then(b => console.log(b.length, b[0], b[1], b[2], b[b.length - 1]));
        console.log(atob(' -_8= ').charCodeAt(0), atob('YQ').charCodeAt(0));
        for (const value of ['A', 'AA=', 'AAA==', '=AAA', 'AA=A', 'AA!A']) {
            try { atob(value); console.log('accepted', value); } catch (_) {}
        }
    "#, "data.js").unwrap();
    assert_eq!(logs(&mut s), ["0:251 97", "0:393217 0 255 128 255"]);
}

#[test]
fn chunked_fetch_resolves_before_eof_and_propagates_network_errors() {
    let mut s = page("");
    s.eval(r#"
        async function watch() {
            const r = await fetch('/stream');
            console.log('headers', r.status, r.headers.get('content-type'));
            const reader = r.body.getReader();
            for (;;) {
                const part = await reader.read();
                if (part.done) break;
                console.log('piece', Array.from(part.value).join(','));
            }
            console.log('closed');
        }
        watch().catch(e => console.log(e.name));
    "#, "stream.js").unwrap();
    for fail in [false, true] {
        if fail { s.eval("watch().catch(e => console.log(e.name))", "again.js").unwrap(); }
        let ask = s.page_mut().fetches.pop().unwrap();
        assert!(ask.stream);
        let id = ask.id;
        s.page_mut().keep_head(id, "http://example.test/stream", "content-type: application/octet-stream");
        s.dispatch(&format!("fetchstart\t{id}\t200")).unwrap();
        assert_eq!(logs(&mut s), ["0:headers 200 application/octet-stream"]);
        s.page_mut().keep_body(id, 200, vec![0, 255]);
        s.dispatch(&format!("fetchchunk\t{id}\t0\t2")).unwrap();
        assert_eq!(logs(&mut s), ["0:piece 0,255"]);
        s.dispatch(&format!("fetchchunk\t{id}\t{}\t0", if fail { -1 } else { 1 })).unwrap();
        assert_eq!(logs(&mut s), [if fail { "0:TypeError" } else { "0:closed" }]);
    }
}

#[test]
fn cancelling_a_network_response_stops_its_exchange() {
    let mut s = page("");
    s.eval("fetch('/stream').then(r => r.body.cancel())", "cancel.js").unwrap();
    let id = s.page_mut().fetches.pop().unwrap().id;
    s.page_mut().keep_head(id, "http://example.test/stream", "");
    s.dispatch(&format!("fetchstart\t{id}\t200")).unwrap();
    assert_eq!(s.page().fetch_aborts, [id]);
}

#[test]
fn everyday_web_apis_are_there() {
    let mut s = page("<div id=a><my-card id=c title=hi></my-card></div>");
    s.eval(r#"
        'use strict';
        // A bare addEventListener is the window's, as in browsers.
        addEventListener('custom', e => console.log('bare', e.type));
        dispatchEvent(new Event('custom'));
        console.log(btoa('hello'), atob('aGVsbG8='), atob(btoa('\xff\x00')).length);
        console.log(new TextDecoder().decode(new TextEncoder().encode('héllo €')));
        const bytes = new Uint8Array([0xEF, 0xBB, 0xBF, 0x61, 0xFF, 0x62, 0xF0, 0x9F, 0x98, 0x80]);
        console.log(new TextDecoder().decode(bytes.subarray(3)) === 'a\uFFFDb\u{1F600}', new TextDecoder().decode(bytes).charCodeAt(0), Array.from(new TextEncoder().encode('x\uD800')).join(','));
        const img = new Image(4, 5);
        console.log(img instanceof HTMLImageElement, img.getAttribute('width'));
        const input = document.createElement('input');
        input.type = 'checkbox';
        console.log(input.type, typeof performance.timing.responseStart, performance.getEntriesByType('navigation').length);
        const v = document.createElement('video');
        console.log(v instanceof HTMLVideoElement, v instanceof HTMLMediaElement, document.getElementById('a') instanceof HTMLDivElement);
        const c = structuredClone({ a: [1, { b: 2 }], m: new Map([[1, 2]]) });
        console.log(JSON.stringify(c.a), c.m.get(1));
        new IntersectionObserver(es => console.log('seen', es[0].isIntersecting, es[0].target.id)).observe(document.getElementById('a'));
        const ac = new AbortController(); ac.signal.addEventListener('abort', () => console.log('aborted')); ac.abort();
        new Blob(['ab', 'c']).text().then(t => console.log('blob', t));
        class MyCard extends HTMLElement {
            static get observedAttributes() { return ['title']; }
            constructor() { super(); this.made = true; }
            connectedCallback() { console.log('connected', this.id, this.made); }
            attributeChangedCallback(n, o, v) { console.log('attr', n, v); }
        }
        customElements.define('my-card', MyCard);
        const el = document.getElementById('c');
        console.log(el instanceof MyCard, customElements.get('my-card') === MyCard);
        const fresh = new MyCard();
        console.log(fresh.localName);
        document.body.appendChild(fresh);
        crypto.getRandomValues(new Uint8Array(4));
        console.log(crypto.randomUUID().length, typeof requestIdleCallback, CSS.supports('display', 'grid'));
    "#, "t.js").unwrap();
    s.dispatch("tick").unwrap();
    let l = logs(&mut s);
    assert_eq!(l, [
        "0:bare custom", "0:aGVsbG8= hello 2", "0:héllo €", "0:true 97 120,239,191,189", "0:true 4", "0:checkbox number 1", "0:true true true",
        "0:[1,{\"b\":2}] 2", "0:aborted", "0:attr title hi", "0:connected c true", "0:true true", "0:my-card",
        "0:connected  true", "0:36 function true", "0:blob abc", "0:seen true a",
    ]);
}

#[test]
fn media_source_feeds_a_video() {
    let mut s = page("<video id=v></video>");
    s.eval(r#"
        console.log(MediaSource.isTypeSupported('video/mp4; codecs="avc1.4d401f"'), MediaSource.isTypeSupported('audio/mp4; codecs="mp4a.40.2"'),
            MediaSource.isTypeSupported('video/webm; codecs="vp9"'), MediaSource.isTypeSupported('video/mp4; codecs="hev1.1.6.L93.B0"'));
        const v = document.getElementById('v');
        const ms = new MediaSource();
        console.log(ms.readyState);
        ms.addEventListener('sourceopen', () => {
            const sb = ms.addSourceBuffer('video/mp4; codecs="avc1.4d401f"');
            const a = ms.addSourceBuffer('audio/mp4; codecs="mp4a.40.2"');
            console.log('open', ms.readyState, ms.sourceBuffers.length);
            sb.addEventListener('updateend', () => {
                console.log('updateend', sb.updating, sb.buffered.length, sb.buffered.end(0), v.buffered.length);
            });
            sb.appendBuffer(new Uint8Array([1, 2, 3]));
            try { sb.appendBuffer(new Uint8Array([4])); } catch (e) { console.log('busy', e.message); }
            window.sb = sb; window.a = a;
        });
        v.src = URL.createObjectURL(ms);
        window.ms = ms;
    "#, "t.js").unwrap();
    s.dispatch("tick").unwrap();
    // The append waits for the browser, bytes and all.
    let taken = std::mem::take(&mut s.page_mut().media_bytes);
    assert_eq!(taken.len(), 1);
    assert_eq!((taken[0].1, &taken[0].2[..]), (0, &[1u8, 2, 3][..]));
    let asked: Vec<String> = std::mem::take(&mut s.page_mut().media).into_iter().map(|(_, v, a)| format!("{v} {a}")).collect();
    assert_eq!(asked, ["mse ", "add video/mp4; codecs=\"avc1.4d401f\"", "add audio/mp4; codecs=\"mp4a.40.2\""]);
    let node = taken[0].0;
    s.dispatch(&format!("mse\t{node}\t0\t1\t0-2.5")).unwrap();
    s.dispatch(&format!("mse\t{node}\t1\t1\t0.5-3")).unwrap();
    s.eval("console.log('both', v_ranges()); function v_ranges() { const b = document.getElementById('v').buffered; return b.length + ' ' + b.start(0) + ' ' + b.end(0); }", "u.js").unwrap();
    s.eval("sb.timestampOffset = 5; sb.abort(); sb.changeType('video/webm; codecs=\"vp9\"'); console.log('offset', sb.timestampOffset);", "o.js").unwrap();
    let asked: Vec<String> = std::mem::take(&mut s.page_mut().media).into_iter().map(|(_, v, a)| format!("{v} {a}")).collect();
    assert_eq!(asked, ["offset 0 5", "abort 0", "type 0 video/webm; codecs=\"vp9\""]);
    s.eval("ms.endOfStream(); console.log(ms.readyState, ms.duration, document.getElementById('v').duration);", "w.js").unwrap();
    let l = logs(&mut s);
    assert_eq!(l, [
        "0:true true true false", "0:closed", "0:open open 2", "0:busy InvalidStateError",
        "0:updateend false 1 2.5 0", "0:both 1 0.5 2.5", "0:offset 5", "0:ended 3 3",
    ]);
}

#[test]
fn media_source_buffer_numbers_survive_replacement() {
    let mut s = page("<video id=v></video>");
    s.eval(r#"
        const v = document.getElementById('v');
        const ms = new MediaSource();
        const list = ms.sourceBuffers;
        ms.onsourceopen = () => {
            const video = ms.addSourceBuffer('video/webm');
            const audio = ms.addSourceBuffer('audio/webm');
            function has(list, buffer) {
                for (let i = 0; i < list.length; i++) if (list[i] === buffer) return true;
                return false;
            }
            console.log('indexed', has(list, video), has(list, audio));
            if (has(list, video)) ms.removeSourceBuffer(video);
            console.log('removed', list.length, list[0] === audio, list[1]);
            try { video.appendBuffer(new Uint8Array([9])); }
            catch (e) { console.log('old', e.message); }
            const replacement = ms.addSourceBuffer('video/mp4');
            console.log('replaced', list.length, list[0] === audio, list[1] === replacement);
            audio.onupdateend = () => console.log('audio-ready');
            replacement.onupdateend = () => console.log('video-ready');
            audio.appendBuffer(new Uint8Array([1]));
            replacement.appendBuffer(new Uint8Array([2]));
        };
        v.src = URL.createObjectURL(ms);
    "#, "replace.js").unwrap();
    s.dispatch("tick").unwrap();
    let appends = std::mem::take(&mut s.page_mut().media_bytes);
    assert_eq!(appends.iter().map(|(_, id, bytes)| (*id, bytes[0])).collect::<Vec<_>>(), [(1, 1), (2, 2)]);
    let node = appends[0].0;
    s.dispatch(&format!("mse\t{node}\t0\t1\t0-5")).unwrap();
    s.dispatch(&format!("mse\t{node}\t2\t1\t0-5")).unwrap();
    s.dispatch(&format!("mse\t{node}\t1\t1\t0-5")).unwrap();
    assert_eq!(logs(&mut s), [
        "0:indexed true true", "0:removed 1 true undefined", "0:old InvalidStateError",
        "0:replaced 2 true true", "0:video-ready", "0:audio-ready",
    ]);
}

#[test]
fn mutation_observers_see_changes() {
    let mut s = page("<div id=a><p id=p>one</p></div>");
    s.eval(r#"
        const a = document.getElementById('a'), p = document.getElementById('p');
        const seen = [];
        const mo = new MutationObserver(rs => { for (const r of rs) seen.push(r.type + ':' + (r.attributeName || '') + ':' + r.addedNodes.length + '/' + r.removedNodes.length + ':' + r.oldValue); console.log(seen.join(' ')); });
        mo.observe(a, { childList: true, subtree: true, attributes: true, attributeOldValue: true, attributeFilter: ['class', 'title'], characterData: true });
        p.className = 'x';
        p.setAttribute('data-skip', '1');
        p.title = 't';
        const s = document.createElement('span');
        a.appendChild(s);
        a.removeChild(s);
        p.firstChild.data = 'uno';
        a.innerHTML = '<b>new</b>';
        console.log('sync', seen.length);
        new MutationObserver(() => console.log('outside')).observe(document.body, { attributes: true });
        a.setAttribute('class', 'q');
        try { new MutationObserver(() => {}).observe(a, {}); } catch (e) { console.log(e.name); }
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), [
        "0:sync 0",
        "0:TypeError",
        "0:attributes:class:0/0:null attributes:title:0/0:null childList::1/0:null childList::0/1:null characterData::0/0:null childList::1/1:null attributes:class:0/0:null",
    ]);
}

#[test]
fn custom_elements_hear_attributes_and_removal() {
    let mut s = page("<div id=a></div>");
    s.eval(r#"
        class XBox extends HTMLElement {
            static get observedAttributes() { return ['size']; }
            connectedCallback() { console.log('in'); }
            disconnectedCallback() { console.log('out'); }
            attributeChangedCallback(n, o, v) { console.log('attr', n, o, v); }
        }
        customElements.define('x-box', XBox);
        const b = document.createElement('x-box');
        document.getElementById('a').appendChild(b);
        b.setAttribute('size', '2');
        b.setAttribute('other', '1');
        b.removeAttribute('size');
        b.remove();
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:in", "0:attr size null 2", "0:attr size 2 null", "0:out"]);
}

#[test]
fn shadow_roots_are_flattened_into_the_host() {
    let mut s = page("<div id=host><span>light</span></div>");
    s.eval(r#"
        const host = document.getElementById('host');
        const root = host.attachShadow({ mode: 'open' });
        root.innerHTML = '<style>b { color: red }</style><b id=in>shadow</b><slot></slot>';
        console.log(host.shadowRoot === root, root.host === host, root.nodeType, host.children.length, host.firstElementChild.tagName);
        console.log(host.innerHTML);
        const inner = root.getElementById('in');
        console.log(inner.getRootNode() === root, inner.getRootNode({ composed: true }) === document, inner.isConnected, host.contains(inner));
        console.log(root.querySelector('slot').assignedNodes().length, root.querySelector('slot').assignedElements()[0].tagName);
        host.addEventListener('click', e => console.log('host heard', e.composedPath().includes(root)));
        inner.click();
        host.textContent = 'plain';
        console.log(host.shadowRoot.firstElementChild.localName, host.childNodes.length, host.textContent.includes('plain'));
        try { host.attachShadow({ mode: 'open' }); } catch (e) { console.log(e.name); }
        const closed = document.createElement('div').attachShadow({ mode: 'closed' });
        console.log(closed.host.shadowRoot);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), [
        "0:true true 11 1 SPAN",
        "0:<span>light</span>",
        "0:true true true false",
        "0:1 SPAN",
        "0:host heard true",
        "0:style 1 true",
        "0:NotSupportedError",
        "0:null",
    ]);
}

#[test]
fn messages_reach_ports_and_the_window() {
    let mut s = page("");
    s.eval(r#"
        const ch = new MessageChannel();
        ch.port1.onmessage = e => console.log('port', JSON.stringify(e.data));
        ch.port2.postMessage({ a: [1] });
        window.addEventListener('message', e => console.log('window', e.data, e.origin, e.source === window));
        window.postMessage('hi', '*');
        window.postMessage('dropped', 'https://elsewhere.test');
        const b1 = new BroadcastChannel('c'), b2 = new BroadcastChannel('c');
        b2.onmessage = e => console.log('broadcast', e.data);
        b1.postMessage(5);
        console.log('sync');
    "#, "t.js").unwrap();
    s.dispatch("tick").unwrap();
    assert_eq!(logs(&mut s), ["0:sync", "0:port {\"a\":[1]}", "0:window hi http://example.test true", "0:broadcast 5"]);
}

#[test]
fn intl_formats_in_english() {
    let mut s = page("");
    let r = s.eval(r#"
        console.log(new Intl.NumberFormat('en-US').format(1234567.891), (1234.5).toLocaleString(), new Intl.NumberFormat('en', { style: 'percent' }).format(0.256));
        console.log(new Intl.NumberFormat('en', { notation: 'compact' }).format(1530000), new Intl.NumberFormat('en', { notation: 'compact' }).format(999), new Intl.NumberFormat('en', { style: 'currency', currency: 'USD' }).format(-3.5));
        console.log(Intl.DateTimeFormat().resolvedOptions().timeZone, new Intl.DateTimeFormat('en-US').format(Date.UTC(2026, 10, 9, 15, 4)));
        console.log(new Intl.DateTimeFormat('en-US', { dateStyle: 'medium' }).format(Date.UTC(2026, 10, 9)), new Intl.DateTimeFormat('en-US', { hour: 'numeric', minute: '2-digit' }).format(Date.UTC(2026, 10, 9, 15, 4)));
        console.log(new Intl.PluralRules('en').select(1), new Intl.PluralRules('en', { type: 'ordinal' }).select(22), new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day'), new Intl.RelativeTimeFormat('en').format(3, 'hours'));
        console.log(new Intl.ListFormat('en').format(['a', 'b', 'c']), ['b', 'a', 'C'].sort(new Intl.Collator().compare).join(''), 'a'.localeCompare('B'), new Intl.Locale('en-us').baseName);
    "#, "t.js");
    assert!(r.is_ok(), "{:?}", logs(&mut s));
    assert_eq!(logs(&mut s), [
        "0:1,234,567.891 1,234.5 26%",
        "0:1.5M 999 -$3.50",
        "0:UTC 11/9/2026",
        "0:Nov 9, 2026 3:04 PM",
        "0:one two yesterday in 3 hours",
        "0:a, b, and c abC -1 en-US",
    ]);
}

#[test]
fn smaller_platform_pieces() {
    let mut s = page("<div id=a><p>one</p><p>two</p></div><video id=v></video>");
    s.eval(r#"
        const d = new DOMParser().parseFromString('<p class=x>hi <b>there</b></p>', 'text/html');
        console.log(d.body.querySelector('.x').textContent, d.querySelector('b').tagName);
        const svg = new DOMParser().parseFromString('<svg viewBox="0 0 2 2"><path d="M0 0"/></svg>', 'image/svg+xml');
        console.log(svg.documentElement.localName, svg.documentElement.getAttribute('viewBox'));
        const e = new DOMException('gone', 'NotFoundError');
        console.log(e instanceof Error, e.name, e.code, DOMException.NOT_FOUND_ERR);
        const r = document.createRange();
        r.selectNodeContents(document.getElementById('a'));
        console.log(r.toString(), r.collapsed, r.createContextualFragment('<i>x</i>').firstChild.tagName);
        const rect = document.getElementById('a').getBoundingClientRect();
        console.log(rect instanceof DOMRect, typeof rect.toJSON().bottom);
        navigator.mediaCapabilities.decodingInfo({ type: 'media-source', video: { contentType: 'video/webm; codecs="vp9"', width: 1280, height: 720, framerate: 30 } })
            .then(i => console.log('decode', i.supported, i.smooth));
        navigator.mediaCapabilities.decodingInfo({ type: 'media-source', video: { contentType: 'video/mp4; codecs="hev1.1.6.L93.B0"', width: 1280, height: 720, framerate: 30 } })
            .then(i => console.log('hevc', i.supported));
        console.log(navigator.cookieEnabled, typeof navigator.sendBeacon, document.fullscreenEnabled, window.frameElement, document.getElementById('v').getVideoPlaybackQuality().droppedVideoFrames);
        const st = document.createElement('style');
        document.head.appendChild(st);
        st.sheet.insertRule('.y { color: red }', 0);
        console.log(st.textContent.trim(), document.styleSheets.length, st.sheet.cssRules.length);
        const an = document.getElementById('a').animate([{ opacity: 0 }, { opacity: 1 }], { duration: 0, fill: 'forwards' });
        an.finished.then(() => console.log('finished', document.getElementById('a').style.opacity, an.playState));
        window.onerror = m => console.log('onerror', m);
        document.getElementById('a').addEventListener('click', () => { throw new Error('boom'); });
        document.getElementById('a').click();
    "#, "t.js").unwrap();
    s.dispatch("tick").unwrap();
    let l = logs(&mut s);
    let l: Vec<&String> = l.iter().filter(|x| !x.starts_with("2:")).collect();
    assert_eq!(l, [
        "0:hi there B", "0:svg 0 0 2 2", "0:true NotFoundError 8 8", "0:onetwo false I", "0:true number",
        "0:true function false null 0", "0:.y { color: red } 1 1", "0:onerror boom",
        "0:decode true true", "0:hevc false", "0:finished 1 finished",
    ]);
}

#[test]
fn current_script_is_set_while_a_script_runs() {
    let mut s = page("<script id=s>1</script>");
    s.eval("console.log(document.getElementById('s')._id)", "t.js").unwrap();
    let id = logs(&mut s)[0].trim_start_matches("0:").to_string();
    s.dispatch(&format!("script\t{id}")).unwrap();
    s.eval("console.log(document.currentScript && document.currentScript.id)", "t.js").unwrap();
    s.dispatch("script\t").unwrap();
    s.eval("console.log(document.currentScript)", "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:s", "0:null"]);
}

#[test]
fn review_fixes_cycles_bound_formatters_shadow_lifecycle() {
    let mut s = page("<div id=a><p id=p></p></div>");
    s.eval(r#"
        new MutationObserver(() => {}).observe(document.body, { childList: true, subtree: true });
        const a = document.getElementById('a'), p = document.getElementById('p');
        try { p.appendChild(a); } catch (e) { console.log(e.name, a.isConnected, a.parentNode === document.body); }
        console.log([1000, 2000].map(new Intl.NumberFormat('en').format).join(' '), [0].map(new Intl.DateTimeFormat('en-US', { timeZone: 'UTC' }).format)[0]);
        class XKid extends HTMLElement { connectedCallback() { console.log('kid in'); } disconnectedCallback() { console.log('kid out'); } }
        customElements.define('x-kid', XKid);
        const root = a.attachShadow({ mode: 'open' });
        root.innerHTML = '<x-kid></x-kid>';
        root.innerHTML = '';
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:HierarchyRequestError true true", "0:1,000 2,000 1/1/1970", "0:kid in", "0:kid out"]);
}

#[test]
fn scripts_the_page_inserts_run() {
    let mut s = page("<head></head><body><div id=a></div></body>");
    s.eval(r#"
        window.ran = [];
        const inline = document.createElement('script');
        inline.textContent = 'ran.push("inline " + (document.currentScript && document.currentScript.id)); var fromInline = 1;';
        inline.id = 'i';
        document.head.appendChild(inline);
        console.log(ran.join(), typeof fromInline);
        const ext = document.createElement('script');
        ext.src = 'player.js';
        ext.onload = () => console.log('loaded', ran.join('|'), window.player);
        document.head.appendChild(ext);
        const bad = document.createElement('script');
        bad.src = 'missing.js';
        bad.addEventListener('error', () => console.log('error event'));
        document.body.appendChild(bad);
        document.getElementById('a').innerHTML = '<script>ran.push("markup")<\/script>';
        const wrapper = document.createElement('div'), nested = document.createElement('script');
        nested.text = 'ran.push("nested")';
        wrapper.appendChild(nested);
        document.body.appendChild(wrapper);
        document.body.appendChild(inline);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:inline i number"]);
    let asked = std::mem::take(&mut s.page_mut().classic_scripts);
    assert!(s.page().fetches.is_empty());
    let urls: Vec<&str> = asked.iter().map(|f| f.url.as_str()).collect();
    assert_eq!(urls, ["player.js", "missing.js"]);
    assert!(asked.iter().all(|ask| s.page().classic_script_current(ask)));
    // The browser evaluates a classic resource without inserting its bytes in
    // fetch storage or going through the page's replaceable eval/fetch globals.
    s.eval("globalThis.fetch = () => { throw new Error('fetch hook'); }; globalThis.eval = () => { throw new Error('eval hook'); };", "hooks.js").unwrap();
    s.dispatch(&format!("script\t{}", asked[0].node)).unwrap();
    s.eval("ran.push('ext ' + document.currentScript.src.split('/').pop()); var player = 'ok';", "player.js").unwrap();
    s.dispatch("script\t").unwrap();
    s.dispatch(&format!("scriptend\t{}\t1", asked[0].node)).unwrap();
    s.dispatch(&format!("scriptend\t{}\t0", asked[1].node)).unwrap();
    assert!(s.page().bodies.is_empty());
    s.dispatch("tick").unwrap();
    let l: Vec<String> = logs(&mut s).into_iter().filter(|x| !x.starts_with("1:")).collect();
    assert_eq!(l, ["0:loaded inline i|nested|ext player.js ok", "0:error event"]);
}

/// Runaway recursion ends the engine with a trap at the same call depth on either tier
/// (wasmi's limit), without overflowing the native stack.
#[test]
fn deep_recursion_traps_cleanly() {
    // On the 8 MiB stack Kaleidoscope runs scripts on (apps/web/build.rs), not a test
    // thread's 2 MiB: the native tier's call depth is sized for that.
    std::thread::Builder::new().stack_size(8 << 20).spawn(|| {
        let mut s = page("");
        assert!(matches!(s.eval("function f(n) { return f(n + 1) + 1 } f(0)", "deep.js"), Err(sex_js::Error::Trapped(_))));
    }).unwrap().join().unwrap();
}

/// A small CPU benchmark; prints which tier ran and how long it took.
#[test]
fn compute_speed() {
    let mut s = page("");
    let t = std::time::Instant::now();
    s.eval("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2) } let a = []; for (let i = 0; i < 20000; i++) a.push(String(i * 7)); a.sort(); console.log(fib(24), a.length)", "bench.js").unwrap();
    assert_eq!(logs(&mut s), ["0:46368 20000"]);
    eprintln!("{} tier: fib(24) + 20k-string sort in {:?}", if Script::<Document>::NATIVE { "native" } else { "wasmi" }, t.elapsed());
}

#[test]
fn frames_talk_through_post_message() {
    // The page around: its iframe's window is a stand-in that hands messages to the browser.
    let mut top = page("<iframe id=f src='https://www.youtube.com/embed/x'></iframe>");
    top.eval(r#"
        const f = document.getElementById('f');
        window.addEventListener('message', e => console.log('top got', JSON.stringify(e.data), e.origin, e.source === f.contentWindow));
        f.addEventListener('load', () => console.log('frame loaded'));
        f.contentWindow.postMessage({event: 'listening', id: 1}, 'https://www.youtube.com');
        console.log(window.parent === window, window.top === window, document.referrer === '', f.contentDocument);
    "#, "t.js").unwrap();
    let node = top.page().dom.descendants(0).into_iter().find(|&n| top.page().dom.tag(n) == Some("iframe")).unwrap() as i64;
    assert_eq!(std::mem::take(&mut top.page_mut().outbox), [(node, r#"{"event":"listening","id":1}"#.to_string(), "https://www.youtube.com".to_string())]);
    top.dispatch(&format!("message\t{node}\thttps://www.youtube.com\t{{\"event\":\"onReady\"}}")).unwrap();
    top.dispatch(&format!("frameload\t{node}")).unwrap();
    top.dispatch("tick").unwrap();
    assert_eq!(logs(&mut top), ["0:true true true null", "0:top got {\"event\":\"onReady\"} https://www.youtube.com true", "0:frame loaded"]);

    // The page inside: parent, top, referrer and ancestorOrigins come from the browser.
    let dom = sex_html::parse::parse("<p>player</p>");
    let mut doc = Document::new(dom, "https://www.youtube.com/embed/x", (320, 180), clock);
    doc.referrer = "https://example.test/".into();
    doc.parent_origin = Some("https://example.test".into());
    let mut inner = Script::new(doc, Limits::default()).unwrap();
    inner.eval(r#"
        window.onmessage = e => console.log('inner got', e.data.event, e.origin, e.source === window.parent);
        console.log(window.parent !== window, window.top === window.parent, document.referrer, location.ancestorOrigins[0], location.ancestorOrigins.length);
        window.parent.postMessage({event: 'onReady'}, '*');
    "#, "t.js").unwrap();
    assert_eq!(std::mem::take(&mut inner.page_mut().outbox), [(-1, r#"{"event":"onReady"}"#.to_string(), "*".to_string())]);
    inner.dispatch("message\tparent\thttps://example.test\t{\"event\":\"listening\"}").unwrap();
    assert_eq!(logs(&mut inner), ["0:true true https://example.test/ https://example.test 1", "0:inner got listening https://example.test true"]);
}


#[test]
fn classic_script_requests_belong_to_connected_unchanged_document_nodes() {
    let source="var remote=document.createElement('script'); remote.src='https://cdn.test/player.js'; document.head.appendChild(remote);";
    let mut s=page("");s.eval(source,"create.js").unwrap();
    let ask=s.page_mut().classic_scripts.remove(0);
    assert!(s.page().fetches.is_empty());
    assert!(s.page().classic_script_current(&ask));
    s.eval("remote.src='https://other.test/changed.js'", "change.js").unwrap();
    assert!(!s.page().classic_script_current(&ask));
    s.eval("remote.src='https://cdn.test/player.js'; remote.remove()", "remove.js").unwrap();
    assert!(!s.page().classic_script_current(&ask));
    let mut other=page("");other.eval(source,"reload.js").unwrap();
    assert_eq!(other.page().classic_scripts[0].node,ask.node);
    assert!(!other.page().classic_script_current(&ask));
    assert!(other.page().classic_script_current(&other.page().classic_scripts[0]));
    other.eval("remote.type='module'", "type.js").unwrap();
    assert!(!other.page().classic_script_current(&other.page().classic_scripts[0]));
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_hot_bytecode_matches_forced_interpreter() {
    let source = r#"
        function add(a,b) { return a+b; }
        function sub(a,b) { return a-b; }
        function mul(a,b) { return a*b; }
        function mix(a,b) { return ((a+b)*3) ^ (a-b); }
        let total=0;
        for(let i=0;i<10000;i++) total+=mix(i,7);
        console.log(total);
        for(let i=0;i<64;i++) { add(i,7); sub(i,7); mul(i,7); }
        console.log(add(2147483647,1),sub(-2147483648,1),mul(65536,65536));
        console.log(Object.is(mul(-1,0),-0),Object.is(mul(0,-1),-0));
        console.log(add('a',1),add(true,1),add(undefined,1),add(1.5,2));
        console.log(add(2n,3n),sub(4n,1n),mul(2n,4n));
        try { add(1n,2); } catch(e) { console.log(e.name); }
        let seen=0; console.log(add({valueOf(){seen++;return 40;}},2),seen);
        try { add({valueOf(){throw new Error('coercion');}},2); } catch(e) { console.log(e.message); }
        function effects(a) { document.body.id='called'; return a+1; }
        for(let i=0;i<64;i++) effects(i);
        console.log(document.body.id);
    "#;
    let mut interpreter=page("");interpreter.set_jit_enabled(false);
    interpreter.eval(source,"differential.js").unwrap();
    let expected=logs(&mut interpreter);
    let mut jit=page("");jit.eval(source,"differential.js").unwrap();
    assert_eq!(logs(&mut jit),expected);
    assert_eq!(interpreter.jit_stats().executed,0);
    #[cfg(all(target_arch="x86_64",target_os="linux"))]
    {
        let stats=jit.jit_stats();
        assert!(stats.compiled>=4,"{stats:?}");
        assert!(stats.executed>9900,"{stats:?}");
        // A negative boundary literal may be float-tagged by QuickJS and
        // fall back at argument validation before entering emitted code.
        assert!(stats.bailouts>=4,"{stats:?}");
    }
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_boolean_branches_match_interpreter_types_and_coercions() {
    let source = r#"
        function flags(x) { return !!(x&1) && !!(x&2) || !!(x&4); }
        function choose(x) { return x && 7; }
        function less(a,b) { return a < b; }
        function strict() { return true === 1; }
        function loose() { return true == 1; }
        let truth=0;
        for(let i=-512;i<512;i++) {
            if(flags(i)) truth++;
            choose(i); less(i,7); strict(); loose();
        }
        console.log(truth,typeof flags(3),flags(3),flags(0));
        console.log(choose(0),choose(-1),typeof choose(0),choose('text'));
        console.log(less(-2147483648,2147483647),typeof less(1,2),strict(),loose());
        console.log(flags(NaN),flags(-0),Object.is(choose(-0),-0));
        let seen=0;
        console.log(flags({valueOf(){seen++;return 3;}}),seen);
        try { flags({valueOf(){throw new Error('coercion');}}); }
        catch(e) { console.log(e.message); }
    "#;
    let mut interpreter=page(""); interpreter.set_jit_enabled(false);
    interpreter.eval(source,"boolean-flow.js").unwrap();
    let expected=logs(&mut interpreter);
    let mut jit=page(""); jit.eval(source,"boolean-flow.js").unwrap();
    assert_eq!(logs(&mut jit),expected);
    assert_eq!(interpreter.jit_stats().executed,0);
    #[cfg(all(target_arch="x86_64",target_os="linux"))]
    {
        let stats=jit.jit_stats();
        assert!(stats.compiled>=3,"{stats:?}");
        assert!(stats.executed>=2900,"{stats:?}");
        assert_eq!(stats.refused,0,"{stats:?}");
    }
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_hot_call_measurement() {
    // Several arithmetic terms amortize the sandbox crossing. A short function's
    // boundary cost is measured separately by the browser smoke fixture.
    let term="(((a+b)*3)^((a-b)*7))";
    let function=format!("function mix(a,b) {{ return {}; }}", vec![term;5].join("+"));
    let workload="let sum=0; for(let i=0;i<100000;i++) sum+=mix(i,17); console.log(sum);";
    let mut expected=None;
    let mut samples=[Vec::new(),Vec::new()];
    for enabled in [false,true,true,false] {
        let mut s=page("");s.set_jit_enabled(enabled);
        s.eval(&function,"define.js").unwrap();
        s.eval("for(let i=0;i<1000;i++) mix(i,17);","warm.js").unwrap();
        let before=s.jit_stats();
        let started=std::time::Instant::now();s.eval(workload,"hot.js").unwrap();
        let elapsed=started.elapsed();let result=logs(&mut s);
        if let Some(ref want)=expected {assert_eq!(&result,want);} else {expected=Some(result);}
        let after=s.jit_stats();
        #[cfg(all(target_arch="x86_64",target_os="linux"))]
        if enabled {assert!(after.executed-before.executed>=99999,"{after:?}");}
        samples[enabled as usize].push(elapsed.as_nanos());
        eprintln!("baseline-jit enabled={enabled} native={} warm_elapsed={elapsed:?} before={before:?} after={after:?}",Script::<Document>::NATIVE);
    }
    eprintln!("baseline-jit paired_ns interpreter={:?} jit={:?}",samples[0],samples[1]);
}

#[test]
fn tag_lookup_uses_literal_names_not_css() {
    let mut s = page("<section id=root><yt:player id=a></yt:player><p id=b></p><div><yt:player id=c></yt:player></div></section><yt:player id=outside></yt:player>");
    s.eval(r#"
        const root = document.getElementById('root');
        const ids = nodes => nodes.map(n => n.id).join(',');
        console.log(ids(root.getElementsByTagName('yt:player')));
        console.log(ids(document.getElementsByTagName('YT:PLAYER')));
        console.log(ids(root.getElementsByTagName('P')));
        console.log(root.getElementsByTagName('*').length,
                    root.getElementsByTagName('section').length);
        console.log(root.getElementsByTagName('').length,
                    root.getElementsByTagName('p,div').length,
                    root.getElementsByTagName('.yt-player').length);
        console.log(root.querySelectorAll('p,div').length);
        let invalidSelector = false;
        try { root.querySelectorAll('yt:player'); } catch (e) { invalidSelector = true; }
        console.log(invalidSelector);
    "#, "tag-lookup.js").unwrap();
    assert_eq!(logs(&mut s), ["0:a,c", "0:a,c,outside", "0:b", "0:4 0", "0:0 0 0", "0:2", "0:true"]);
}

#[test]
fn classic_resource_errors_preserve_values_and_mute_cross_origin_details() {
    let mut s=page("");
    s.eval("var original=new TypeError('same-origin failure'); window.onerror=(message,source,line,column,error)=>console.log('handler',message,error===original,error instanceof TypeError); window.addEventListener('error',e=>console.log('listener',e.message,e.error===original));", "handlers.js").unwrap();
    assert_eq!(s.eval_resource("throw original", "http://example.test/same.js", false),Err(sex_js::Error::Thrown));
    let out:Vec<String>=logs(&mut s).into_iter().filter(|line|line.starts_with("0:")).collect();
    assert_eq!(out,["0:handler same-origin failure true true","0:listener same-origin failure true"]);
    let mut s=page("");
    s.eval("window.onerror=(message,source,line,column,error)=>console.log('handler',message,error===null); window.addEventListener('error',e=>console.log('listener',e.message,e.error===null));", "handlers.js").unwrap();
    assert_eq!(s.eval_resource("throw new Error('private cross-origin detail')", "https://remote.test/opaque.js", true),Err(sex_js::Error::Thrown));
    let out=logs(&mut s);
    assert_eq!(out,["2:Script error.","0:handler Script error. true","0:listener Script error. true"]);
    assert!(s.page().bodies.is_empty());
}

#[test]
fn promise_rejection_event_constructor_preserves_native_identity() {
    let mut s=page("");
    s.eval(r#"
      const native=Promise, p=Promise.resolve(4), reason={code:7};
      const e=new PromiseRejectionEvent('test',{promise:p,reason,cancelable:true});
      console.log(Promise===native,e instanceof Event,e.promise===p,e.reason===reason,e.cancelable,e.defaultPrevented,e.composed,e.isTrusted);
      e.preventDefault();console.log(e.defaultPrevented,Object.prototype.toString.call(e));
      const d=Object.getOwnPropertyDescriptor(PromiseRejectionEvent.prototype,'promise');
      let brand=false;try{d.get.call({})}catch(x){brand=x instanceof TypeError}
      let readonly=false;try{(()=>{'use strict';e.promise={}})()}catch(x){readonly=x instanceof TypeError}
      console.log(d.enumerable,d.configurable,d.set===undefined,brand,readonly);
      let invalid=0;for(const init of [undefined,{}, {promise:null},{promise:4}]){try{new PromiseRejectionEvent('x',init)}catch(x){if(x instanceof TypeError)invalid++}}
      const object={};console.log(invalid,new PromiseRejectionEvent('x',{promise:object}).promise===object);
      // The SDK's real native-Promise retention condition, without changing Promise.
      const retained=Promise&&(typeof PromiseRejectionEvent!=='undefined'||!globalThis.Promise||Promise.toString().indexOf('[native code]')===-1);
      console.log(!!retained,Promise.toString().includes('[native code]'));
    "#,"construct.js").unwrap();
    assert_eq!(logs(&mut s),["0:true true true true true false false false","0:true [object PromiseRejectionEvent]","0:true true true true true","0:4 true","0:true true"]);
}

#[test]
fn native_rejection_tasks_support_cancel_late_handle_and_same_checkpoint_catch() {
    let mut s=page("");
    s.eval(r#"
      var reason={identity:1}, p=Promise.reject(reason), phases=[];
      onunhandledrejection=e=>{phases.push('unhandled');console.log('unhandled',e.promise===p,e.reason===reason,e.cancelable,e.isTrusted);e.preventDefault();};
      onrejectionhandled=e=>{phases.push('handled');console.log('handled',e.promise===p,e.reason===reason,e.cancelable,e.isTrusted);};
      console.log('body',phases.length);
    "#,"reject.js").unwrap();
    assert_eq!(logs(&mut s),["0:body 0"]);
    s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:unhandled true true true true"]);
    s.eval("p.catch(()=>{});console.log('late',phases.join(','));","catch.js").unwrap();
    assert_eq!(logs(&mut s),["0:late unhandled"]);
    s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:handled true true false true"]);
    s.eval("Promise.reject('sync').catch(()=>{});let q=Promise.reject('microtask');queueMicrotask(()=>q.catch(()=>{}));","caught.js").unwrap();
    s.dispatch("tick").unwrap();assert!(logs(&mut s).is_empty());
}

#[test]
fn rejection_default_logging_and_catch_during_notification() {
    let mut s=page("");
    s.eval("var p=Promise.reject('default reason'); onunhandledrejection=e=>console.log('default',e.defaultPrevented);","reject.js").unwrap();
    s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:default false","2:Unhandled promise rejection: default reason"]);
    s.eval("onrejectionhandled=()=>console.log('FAIL handled during notification');onunhandledrejection=e=>{e.preventDefault();e.promise.catch(()=>{});console.log('caught in event')};Promise.reject('inside');","inside.js").unwrap();
    s.dispatch("tick").unwrap();s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:caught in event"]);
}

#[test]
fn rejection_waits_for_pending_jobs_and_tick_reports_new_notifications() {
    let mut s=page("");
    s.eval("var p=Promise.reject('pending');onunhandledrejection=e=>console.log('FAIL early event');setTimeout(()=>queueMicrotask(()=>p.catch(()=>console.log('caught before notify'))),0);","pending.js").unwrap();
    s.dispatch("tick").unwrap();s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:caught before notify"]);
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('after tick')};setTimeout(()=>queueMicrotask(()=>Promise.reject('new')),0);","new.js").unwrap();
    let next=s.dispatch("tick").unwrap();assert!(next>=0,"new rejection notification lost its wakeup: {next}");
    s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:after tick"]);
}

#[test]
fn rejection_source_muting_is_per_function_and_script_lifetime() {
    let mut s=page("");
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('event',e.reason)};","handler.js").unwrap();
    s.eval_resource("Promise.reject('opaque immediate');setTimeout(()=>Promise.reject('opaque delayed'),0);globalThis.opaque=()=>{throw 'opaque callback'};globalThis.opaqueAsync=async()=>{await 0;throw 'opaque async'};", "https://remote.test/opaque.js",true).unwrap();
    s.eval("Promise.resolve().then(opaque);opaqueAsync();","caller.js").unwrap();
    for _ in 0..4{s.dispatch("tick").unwrap();}assert!(logs(&mut s).is_empty());
    s.eval("Promise.reject('owned');(async()=>{await 0;throw 'owned async'})();setTimeout(()=>Promise.reject('owned delayed'),0);","owned.js").unwrap();
    for _ in 0..4{s.dispatch("tick").unwrap();}
    let got=logs(&mut s);assert!(got.contains(&"0:event owned".into()),"{got:?}");assert!(got.contains(&"0:event owned async".into()),"{got:?}");assert!(got.contains(&"0:event owned delayed".into()),"{got:?}");assert_eq!(got.len(),3,"{got:?}");
    s.eval_resource("Promise.reject('readable cross origin')","https://remote.test/readable.js",false).unwrap();s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:event readable cross origin"]);
    drop(s);
    let mut fresh=page("");fresh.eval("onunhandledrejection=e=>{e.preventDefault();console.log('fresh',e.reason)};Promise.reject('new document');","fresh.js").unwrap();fresh.dispatch("tick").unwrap();assert_eq!(logs(&mut fresh),["0:fresh new document"]);
}

#[test]
fn rejection_provenance_survives_bound_generated_and_async_generator_callbacks() {
    let mut s = page("");
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('event',e.reason)}", "handler.js").unwrap();
    s.eval_resource(r#"
      globalThis.boundOpaque=(()=>{throw 'bound opaque'}).bind(null);
      globalThis.proxyOpaque=new Proxy(()=>{throw 'proxy opaque'},{});
      globalThis.evalOpaque=(0,eval)('(()=>{throw "eval opaque"})');
      globalThis.functionOpaque=new Function('throw "function opaque"');
      globalThis.generatorOpaque=async function*(){await 0;throw 'generator opaque'};
    "#, "https://remote.test/opaque.js", true).unwrap();
    s.eval(r#"
      Promise.resolve().then(boundOpaque);Promise.resolve().then(proxyOpaque);
      Promise.resolve().then(evalOpaque);Promise.resolve().then(functionOpaque);
      generatorOpaque().next();
      // Generated code has no independent fetch policy after an opaque script.
      Promise.resolve().then(new Function('throw "unknown generated"'));
      globalThis.generatorOwned=async function*(){await 0;throw 'generator owned'};
      generatorOwned().next();
    "#, "owned.js").unwrap();
    for _ in 0..4 { s.dispatch("tick").unwrap(); }
    assert_eq!(logs(&mut s), ["0:event generator owned"]);
}

#[test]
fn rejection_source_policy_tracks_redirects_and_fails_closed_at_its_bound() {
    let mut s = page("");
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('event',e.reason)}", "handler.js").unwrap();
    s.page_mut().keep_source_policy("http://example.test/redirect.js", "https://remote.test/final.js");
    s.eval("Promise.reject('redirected opaque')", "http://example.test/redirect.js#module").unwrap();
    // A URL previously used as a requested redirect name must not mask the
    // origin of a later final response URL with the same spelling.
    s.page_mut().keep_source_policy("https://remote.test/reused.js", "http://example.test/final.js");
    s.page_mut().keep_source_policy("http://example.test/second-redirect.js", "https://remote.test/reused.js");
    s.eval("Promise.reject('redirect alias opaque')", "http://example.test/second-redirect.js").unwrap();
    s.page_mut().keep_source_policy("http://example.test/owned.js", "http://example.test/final.js");
    s.eval("Promise.reject('redirected owned')", "http://example.test/owned.js").unwrap();
    s.dispatch("tick").unwrap();
    assert_eq!(logs(&mut s), ["0:event redirected owned"]);
    for n in 0..130 { s.page_mut().keep_source_policy(&format!("http://example.test/{n}.js"), "http://example.test/final.js"); }
    s.eval("Promise.reject('unknown overflow')", "new.js").unwrap();
    s.eval("Promise.reject('retained known')", "http://example.test/owned.js").unwrap();
    s.dispatch("tick").unwrap();
    assert_eq!(logs(&mut s), ["0:event retained known"]);
}

#[test]
fn rejection_initializer_retains_native_checkpoint_and_reports_its_actual_promise() {
    let mut s = page("");
    s.eval(r#"
      const NativePromise=Promise;
      // This is the captured SDK's actual native-Promise selection condition.
      function select(a){if(a&&(typeof PromiseRejectionEvent!=='undefined'||!globalThis.Promise||Promise.toString().indexOf('[native code]')===-1))return a;throw Error('polyfill selected')}
      globalThis.selected=select(Promise);globalThis.initialized=false;
      var reason={initializer:true}, initializer=Promise.resolve().then(()=>{initialized=true;throw reason});
      onunhandledrejection=e=>{e.preventDefault();console.log('initializer',e.promise===initializer,e.reason===reason)};
      console.log('body',initialized,selected===NativePromise);
    "#, "sdk.js").unwrap();
    s.eval("console.log('following script',initialized)", "inline.js").unwrap();
    assert_eq!(logs(&mut s), ["0:body false true", "0:following script true"]);
    s.dispatch("tick").unwrap();
    assert_eq!(logs(&mut s), ["0:initializer true true"]);
}

#[test]
fn rejection_queues_are_isolated_and_destroyed_with_the_document_vm() {
    let mut parent = page("");
    let mut frame = page("");
    frame.page_mut().parent_origin=Some("http://parent.test".into());
    parent.eval("onunhandledrejection=e=>{e.preventDefault();console.log('parent',e.reason)};Promise.reject('parent reason')", "parent.js").unwrap();
    frame.eval("onunhandledrejection=e=>{e.preventDefault();console.log('frame',e.reason)};Promise.reject('frame reason')", "frame.js").unwrap();
    frame.dispatch("tick").unwrap();
    assert_eq!(logs(&mut frame), ["0:frame frame reason"]);
    assert!(logs(&mut parent).is_empty());
    parent.dispatch("tick").unwrap();
    assert_eq!(logs(&mut parent), ["0:parent parent reason"]);
    frame.eval("Promise.reject('destroyed frame');setTimeout(()=>Promise.reject('destroyed timer'),0)", "old.js").unwrap();
    drop(frame); // Frame navigation/destruction drops its entire wasm heap and timers.
    let mut replacement = page("");
    replacement.eval("onunhandledrejection=e=>{e.preventDefault();console.log('replacement',e.reason)};Promise.reject('new reason')", "new.js").unwrap();
    replacement.dispatch("tick").unwrap();parent.dispatch("tick").unwrap();
    assert_eq!(logs(&mut replacement), ["0:replacement new reason"]);
    assert!(logs(&mut parent).is_empty());
}

#[test]
fn rejection_event_dictionary_converts_once_in_webidl_member_order() {
    let mut s = page("");
    s.eval(r"
      const order=[], p={};const init={};
      for(const [k,v] of [['bubbles',true],['cancelable',true],['composed',true],['promise',p],['reason',7]])Object.defineProperty(init,k,{get(){order.push(k);return v}});
      const e=new PromiseRejectionEvent({toString(){order.push('type');return 'test'}},init);
      console.log(order.join(','),e.promise===p,e.reason,e.bubbles,e.cancelable,e.composed);
      Number.prototype.promise=p;let rejected=false;try{new PromiseRejectionEvent('x',7)}catch(e){rejected=e instanceof TypeError}delete Number.prototype.promise;console.log(rejected);
      const fn=()=>{};console.log(new PromiseRejectionEvent('x',{promise:fn}).promise===fn);
    ", "dictionary.js").unwrap();
    assert_eq!(logs(&mut s),["0:type,bubbles,cancelable,composed,promise,reason true 7 true true true","0:true","0:true"]);
}

#[test]
fn rejection_dom_tasks_cannot_be_canceled_as_page_timer_ids() {
    let mut s=page("");
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('private task',e.reason)};Promise.reject('kept');","reject.js").unwrap();
    s.eval("for(let i=0;i<100;i++)clearTimeout(i);","clear.js").unwrap();
    s.dispatch("tick").unwrap();assert_eq!(logs(&mut s),["0:private task kept"]);
}

#[test]
fn rejection_from_an_opaque_thenable_callback_stays_muted() {
    let mut s=page("");
    s.eval_resource("globalThis.opaqueThenable={then(){throw 'opaque thenable callback'}}", "https://remote.test/thenable.js", true).unwrap();
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('FAIL opaque thenable reason',e.reason)};Promise.resolve(opaqueThenable)", "owned.js").unwrap();
    for _ in 0..3 {s.dispatch("tick").unwrap();}
    let got=logs(&mut s);assert!(got.is_empty(),"{got:?}");
}

#[test]
fn opaque_adoption_paths_keep_callback_getter_and_pending_chain_provenance() {
    let mut s=page("");
    s.eval_resource(r#"
      globalThis.opaqueThrow={then(){throw 'opaque then throw'}};
      globalThis.opaqueReject={then(resolve,reject){reject('opaque then reject')}};
      globalThis.opaqueGetter={get then(){throw 'opaque getter throw'}};
      globalThis.opaqueBound={then:(function(){throw 'opaque bound throw'}).bind(null)};
      globalThis.opaqueProxy=new Proxy({}, {get(){throw 'opaque proxy throw'}});
      globalThis.opaqueExecutor=()=>{throw 'opaque executor throw'};
      globalThis.opaqueSettled={then(resolve,reject){resolve(17);reject('ignored rejection');throw 'ignored throw'}};
      globalThis.opaquePromise=Promise.resolve(1);
      Object.defineProperty(opaquePromise,'constructor',{get(){throw 'opaque constructor throw'}});
    "#, "https://remote.test/adoption.js", true).unwrap();
    s.eval(r#"
      onunhandledrejection=e=>{e.preventDefault();console.log('FAIL opaque adoption',e.reason)};
      for(const value of [opaqueThrow,opaqueReject,opaqueGetter,opaqueBound,opaqueProxy]){
        Promise.resolve(value);new Promise(resolve=>resolve(value));
        (async()=>{await value})();(async function*(){await value})().next();
      }
      new Promise(opaqueExecutor);
      (async()=>{await opaquePromise})();(async function*(){await opaquePromise})().next();
      const g=(async function*(){})();g.return(opaquePromise);
      // Reactions were registered while the wrapper was still pending/untainted.
      const pending=Promise.resolve(opaqueThrow);pending.then();pending.then().then();
      Promise.resolve(opaqueSettled).then(v=>console.log('settled once',v));
    "#, "owned.js").unwrap();
    for _ in 0..5 {s.dispatch("tick").unwrap();}
    assert_eq!(logs(&mut s),["0:settled once 17"]);
}

#[test]
fn ordinary_owned_adoption_stays_observable_after_opaque_jobs() {
    let mut s=page("");
    s.eval_resource("globalThis.opaque={then(){throw 'private'}}", "https://remote.test/opaque.js", true).unwrap();
    s.eval("Promise.resolve(opaque).catch(()=>{});", "drain-opaque.js").unwrap();
    s.eval(r#"
      onunhandledrejection=e=>{e.preventDefault();console.log('owned',e.reason)};
      Promise.resolve({then(){throw 'ordinary then'}});
      new Promise(resolve=>resolve({then(resolve,reject){reject('ordinary reject')}}));
      Promise.resolve({get then(){throw 'ordinary getter'}});
      (async()=>{await {then(){throw 'ordinary await'}}})();
      new Promise(()=>{throw 'ordinary executor'});
      const ownPromise=Promise.resolve(1);Object.defineProperty(ownPromise,'constructor',{get(){throw 'ordinary constructor'}});(async()=>{await ownPromise})();
      // Ignored later resolution must not retroactively taint an owned Promise.
      const settled=new Promise(resolve=>{resolve(1);resolve(opaque)});
      settled.then(()=>{throw 'ordinary after ignored'});
    "#, "owned.js").unwrap();
    for _ in 0..5 {s.dispatch("tick").unwrap();}
    let mut got=logs(&mut s);got.sort();
    let mut want=vec!["0:owned ordinary then","0:owned ordinary reject","0:owned ordinary getter","0:owned ordinary await","0:owned ordinary executor","0:owned ordinary constructor","0:owned ordinary after ignored"];
    want.sort();assert_eq!(got,want);
}

#[test]
fn opaque_native_bound_and_finally_callbacks_keep_their_creation_origin() {
    let mut s=page("");
    s.eval_resource(r#"
      globalThis.boundNative=Promise.reject.bind(Promise,'opaque bound native');
      globalThis.finallyOpaque=()=>{throw 'opaque finally'};
    "#, "https://remote.test/native-bind.js", true).unwrap();
    s.eval(r#"
      onunhandledrejection=e=>{e.preventDefault();console.log('FAIL native wrapper',e.reason)};
      queueMicrotask(boundNative);setTimeout(boundNative,0);
      Promise.resolve().then(boundNative);Promise.resolve().finally(finallyOpaque);
    "#, "owned.js").unwrap();
    for _ in 0..5{s.dispatch("tick").unwrap();}
    let got=logs(&mut s);assert!(got.is_empty(),"{got:?}");
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('owned bound',e.reason)};queueMicrotask(Promise.reject.bind(Promise,'visible'));Promise.resolve().finally(()=>{throw 'visible finally'});", "owned-bound.js").unwrap();
    for _ in 0..3{s.dispatch("tick").unwrap();}
    let mut got=logs(&mut s);got.sort();assert_eq!(got,["0:owned bound visible","0:owned bound visible finally"]);
}

#[test]
fn adoption_provenance_does_not_invoke_accessors_or_proxy_traps_twice() {
    let mut s=page("");
    s.eval_resource("globalThis.getterCalls=0;globalThis.proxyCalls=0;globalThis.onceGetter={get then(){getterCalls++;throw 'private getter'}};globalThis.onceProxy=new Proxy({}, {get(){proxyCalls++;throw 'private proxy'}});", "https://remote.test/once.js", true).unwrap();
    s.eval("onunhandledrejection=e=>{e.preventDefault();console.log('FAIL lookup',e.reason)};Promise.resolve(onceGetter);Promise.resolve(onceProxy);", "owned.js").unwrap();
    for _ in 0..3{s.dispatch("tick").unwrap();}
    s.eval("console.log('lookup counts',getterCalls,proxyCalls)","counts.js").unwrap();
    assert_eq!(logs(&mut s),["0:lookup counts 1 1"]);
}

#[test]
fn a_pending_finally_wrapper_rechecks_captured_proxy_provenance() {
    let mut s=page("");
    s.eval("var release,handler={apply(){}};const proxy=new Proxy(()=>{},handler);new Promise(resolve=>release=resolve).finally(proxy);onunhandledrejection=e=>{e.preventDefault();console.log('FAIL captured proxy',e.reason)};", "before-opaque.js").unwrap();
    s.eval_resource("handler.apply=()=>{throw 'opaque later trap'}", "https://remote.test/later.js", true).unwrap();
    s.eval("release()", "owned.js").unwrap();
    for _ in 0..3{s.dispatch("tick").unwrap();}
    let got=logs(&mut s);assert!(got.is_empty(),"{got:?}");
}

#[test]
fn resize_observes_host_viewport_and_does_not_supply_dimensions_from_script_message() {
    let mut s = page("<p>resize</p>");
    s.eval("addEventListener('resize',e=>console.log(e.type,e.target===window,innerWidth,innerHeight)); window.onresize=()=>console.log('property',innerWidth,innerHeight);", "resize.js").unwrap();
    s.page_mut().viewport=(1264,676);
    s.dispatch("resize").unwrap();
    assert_eq!(logs(&mut s),["0:resize true 1264 676","0:property 1264 676"]);
    s.page_mut().viewport=(0,0);
    s.dispatch("resize\t99999\t99999").unwrap();
    assert_eq!(logs(&mut s),["0:resize true 0 0","0:property 0 0"]);
}

#[test]
fn svg_elements_have_their_namespace_and_class() {
    let mut s = page("<div id=d><svg id=s viewBox='0 0 24 24'><path id=p d='M0 0'/><title id=t>x</title></svg><title>doc</title></div>");
    s.eval(r#"
        const NS = 'http://www.w3.org/2000/svg';
        const svg = document.getElementById('s'), path = document.getElementById('p'), t = document.getElementById('t');
        const made = document.createElementNS(NS, 'linearGradient'), use = document.createElementNS(NS, 'a');
        const div = document.getElementById('d'), html = document.createElementNS('http://www.w3.org/1999/xhtml', 'span');
        console.log(svg instanceof SVGSVGElement, path instanceof SVGElement, path instanceof HTMLElement, path instanceof Element,
            path.namespaceURI === NS, path.tagName, t instanceof SVGElement, document.querySelector('div > title') instanceof SVGElement,
            made instanceof SVGElement, made.tagName, use instanceof SVGElement, div.namespaceURI, html instanceof HTMLElement, path.ownerSVGElement === svg);
        // YouTube's check: an element's nodeType is Node.ELEMENT_NODE.
        console.log(path.nodeType === Node.ELEMENT_NODE, svg.nodeName, document.createTextNode('x').nodeType === Node.TEXT_NODE, div.ELEMENT_NODE, Node.DOCUMENT_POSITION_FOLLOWING);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true true false true true path true false true linearGradient true http://www.w3.org/1999/xhtml true true", "0:true svg true 1 4"]);
}

#[test]
fn pointer_events_overlay_inheritance_override_and_restyle() {
    use sex_html::layout::{self, FontKey, Host};
    struct Fixed;
    impl Host for Fixed {
        fn text_width(&self, text: &str, f: FontKey) -> i32 { text.len() as i32 * f.size / 2 }
        fn metrics(&self, f: FontKey) -> (i32, i32) { (f.size * 4 / 5, f.size / 5) }
    }
    let mut s = page("<body style='margin:0'><button id=under style='width:200px;height:100px'>Under</button><div id=overlay style='position:absolute;left:0;top:0;width:200px;height:100px;pointer-events:none'><span id=inherited>Decoration</span><button id=child style='position:absolute;left:100px;top:0;width:100px;height:40px;pointer-events:auto'>Child</button></div></body>");
    let id = |d: &Document, name: &str| d.dom.descendants(0).into_iter().find(|&n| d.dom.attr(n,"id") == Some(name)).unwrap();
    let under=id(s.page_mut(),"under"); let overlay=id(s.page_mut(),"overlay");
    let child=id(s.page_mut(),"child"); let inherited=id(s.page_mut(),"inherited");
    fn layout_doc(d: &mut Document, css: &str) {
        let styles=sex_html::styles(&d.dom,&[css],410,330);
        let p=layout::layout_in(&d.dom,&styles,410,330,&Fixed);
        d.set_boxes(&p.boxes); d.set_layers(&p.layers); d.set_pointer_styles(&styles);
    }
    layout_doc(s.page_mut(), "");
    assert!(!s.page_mut().accepts_pointer(overlay));
    assert!(!s.page_mut().accepts_pointer(inherited));
    assert_eq!(s.page_mut().node_at(10,60),Some(under));
    assert_eq!(s.page_mut().node_at(150,20),Some(child));
    // Exclusion from hit testing does not remove geometry or event bubbling.
    assert!(s.page_mut().rects[overlay].is_some());
    s.eval("document.getElementById('overlay').addEventListener('click',()=>console.log('bubble')); document.getElementById('child').addEventListener('click',()=>console.log('child'));", "events.js").unwrap();
    s.dispatch(&format!("mouse\tdown\t{child}\t150\t20\t0\t1\t0")).unwrap();
    s.dispatch(&format!("mouse\tup\t{child}\t150\t20\t0\t0\t0")).unwrap();
    assert_eq!(logs(&mut s), ["0:child", "0:bubble"]);
    layout_doc(s.page_mut(), "#overlay { pointer-events: auto !important }");
    assert_eq!(s.page_mut().node_at(10,60),Some(overlay));
    layout_doc(s.page_mut(), "#child { pointer-events: inherit !important }");
    assert_eq!(s.page_mut().node_at(150,20),Some(under));
    layout_doc(s.page_mut(), "#child { pointer-events: unset !important }");
    assert_eq!(s.page_mut().node_at(150,20),Some(under));
    layout_doc(s.page_mut(), "#child { pointer-events: initial !important }");
    assert_eq!(s.page_mut().node_at(150,20),Some(child));
}

#[test]
fn pointer_default_link_follows_hit_target_and_ancestor() {
    let mut d = Document::new(sex_html::parse::parse("<body><a id=under href='/under'>Under</a><a id=over href='/over' style='pointer-events:none'><span id=child style='pointer-events:auto'>Child</span></a></body>"), "https://example.test/", (410,330), clock);
    let id=|name: &str| d.dom.descendants(0).into_iter().find(|&n|d.dom.attr(n,"id")==Some(name)).unwrap();
    let (under,over,child)=(id("under"),id("over"),id("child"));
    d.rects=vec![None;d.dom.nodes.len()];
    d.rects[under]=Some((0,0,100,100));d.rects[over]=Some((0,0,100,100));d.rects[child]=Some((50,0,50,50));
    let styles=sex_html::styles(&d.dom,&[],410,330);d.set_pointer_styles(&styles);
    let links=[under,over].map(|node|sex_html::layout::Link{x:0,y:0,w:100,h:100,href:String::new(),node});
    assert_eq!(d.pointer_link_at(10,80,&links),Some(under));
    assert_eq!(d.pointer_link_at(75,25,&links),Some(over));
    let styles=sex_html::styles(&d.dom,&["#over {pointer-events:auto !important}"],410,330);d.set_pointer_styles(&styles);
    assert_eq!(d.pointer_link_at(10,80,&links),Some(over));
}

#[test]
fn constructed_styles_apply_update_remove_and_stay_out_of_dom() {
    let mut s = page("<html><head><style>.target {font-size:11px}</style></head><body><p id=outside class=target>x</p><div id=host></div></body></html>");
    s.eval(r#"
      const sheet = new CSSStyleSheet();
      sheet.replaceSync('.target {font-size:23px}');
      document.adoptedStyleSheets = [sheet, ...document.adoptedStyleSheets];
      const shadow = document.getElementById('host').attachShadow({mode:'open'});
      shadow.innerHTML = '<p id="inside" class="target">y</p>';
      shadow.adoptedStyleSheets.push(sheet);
      console.log(document.adoptedStyleSheets.length, document.styleSheets.length, document.querySelectorAll('style').length);
      try { document.adoptedStyleSheets.push(document.querySelector('style').sheet); } catch(e) { console.log(e.name); }
    "#, "adopt.js").unwrap();
    assert_eq!(logs(&mut s), ["0:1 1 1", "0:NotAllowedError"]);
    fn sizes(s: &Script<Document>) -> Vec<i32> {
        let d = &s.page().dom;
        let styles = sex_html::styles(d, &[], 410, 330);
        d.descendants(0).into_iter().filter(|&n| matches!(d.attr(n,"id"),Some("outside"|"inside"))).map(|n| styles[n].as_ref().unwrap().font_size).collect()
    }
    assert_eq!(sizes(&s), [23,23]);
    s.eval("sheet.replaceSync('.target {font-size:31px}'); document.adoptedStyleSheets.pop();", "adopt.js").unwrap();
    assert_eq!(sizes(&s), [11,31]);
    s.eval("shadow.innerHTML = '<p id=inside class=target>new</p>'; sheet.insertRule('.target {font-size:37px}',1);", "adopt.js").unwrap();
    assert_eq!(sizes(&s), [11,37]);
    s.eval("sheet.disabled = true", "adopt.js").unwrap();
    assert_eq!(sizes(&s), [11,11]);
    s.eval("sheet.disabled = false; shadow.adoptedStyleSheets.length = 0", "adopt.js").unwrap();
    assert_eq!(sizes(&s), [11,11]);
    assert!(s.page().dom.adopted_styles.is_empty());
}

#[test]
fn wikipedia_popup_complex_exclusions_and_selector_alternatives() {
    let mut s = page("<div id=mw-content-text><a id=ok href=/wiki/A title=A>A</a><span class=mw-cite-backlink><a id=no href=/wiki/B title=B>B</a></span><a id=new class=new href=/wiki/C title=C>C</a></div>");
    s.eval(r##"
      const sel = '#mw-content-text a[href][title]:not(.extiw, .mw-selflink, .image, .new, .internal, .external, .mw-cite-backlink a, .oo-ui-buttonElement-button, .ve-ce-surface a, .ext-discussiontools-init-timestamplink, .cancelLink a, .mw-selflink-fragment, [href^="#"])';
      console.log(document.querySelectorAll(sel).map(e=>e.id).join(','));
      console.log(document.getElementById('ok').closest(sel).id, document.getElementById('no').closest(sel));
      console.log(document.querySelectorAll('a:is(.missing, .mw-cite-backlink a)').map(e=>e.id).join(','));
      console.log(document.querySelectorAll('a:where(.missing, .new)').map(e=>e.id).join(','));
    "##,"popups.js").unwrap();
    assert_eq!(logs(&mut s), ["0:ok", "0:ok null", "0:no", "0:new"]);
    assert_eq!(sex_html::css::parse_selector("a:where(#x)").unwrap().specificity, 1);
    assert_eq!(sex_html::css::parse_selector("a:is(.x,#y)").unwrap().specificity, 65537);
    let nested = format!("{}a{}", ":not(".repeat(40), ")".repeat(40));
    assert!(sex_html::css::parse_selector(&nested).is_none());
}

#[test]
fn github_fragment_clone_and_document_domain() {
    let mut s = page("<template id=copy><div><button value=copy>Copy</button></div></template>");
    s.eval(r#"
      const content = document.getElementById('copy').content;
      const cloned = content.cloneNode(true);
      console.log(cloned instanceof DocumentFragment, cloned.children.length, cloned.children[0].children[0].value);
      cloned.children[0].children[0].value = 'changed';
      console.log(content.children[0].children[0].value, content.cloneNode(false).childNodes.length);
      document.body.appendChild(cloned);
      console.log(cloned.childNodes.length, document.body.lastElementChild.children[0].value);
      console.log(document.domain);
      document.domain = 'example.test';
      try { document.domain = 'test'; } catch(e) { console.log(e.name); }
    "#, "github.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true 1 copy", "0:copy 0", "0:0 changed", "0:example.test", "0:SecurityError"]);
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_captured_scalars_refresh_and_keep_types() {
    let source = r#"
      function counter() {
        let state = 1;
        return {read() {return state;}, set(v) {state=v;}, equal(v) {return state===v;}};
      }
      const c=counter();
      for (let i=0;i<96;i++) {c.read(); c.equal(i);}
      c.set(true);
      for (let i=0;i<96;i++) {c.read(); c.equal(true);}
      console.log(c.read(),typeof c.read(),c.equal(true),c.equal(1));
      c.set(17); console.log(c.read(),typeof c.read(),c.equal(17));
      const obj={x:42}; c.set(obj); console.log(c.read()===obj,c.equal(obj));
      c.set(-0); console.log(Object.is(c.read(),-0));
      c.set(undefined); console.log(c.read(),c.equal(undefined));
      c.set(9n); console.log(c.read()===9n);
      // Writes still use the interpreter and execute exactly once.
      let x=0; function effect() {return ++x;}
      for(let i=0;i<96;i++) effect(); console.log(x);
      function extra(a) {let unused; return a+1;}
      for(let i=0;i<96;i++) extra(i,'ignored');
      console.log(extra(4,5),extra());
    "#;
    let mut off=page(""); off.set_jit_enabled(false); off.eval(source,"captured.js").unwrap();
    let expected=logs(&mut off);
    let mut on=page(""); on.eval(source,"captured.js").unwrap();
    assert_eq!(logs(&mut on),expected);
    #[cfg(all(target_arch="x86_64",target_os="linux"))]
    { assert!(on.jit_stats().compiled>=4,"{:?}",on.jit_stats()); assert!(on.jit_stats().executed>128); }
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_cold_functions_do_not_exclude_later_hot_code() {
    let mut source=String::new();
    for i in 0..96 { source.push_str(&format!("(function(){{return {};}})();",i+100)); }
    source.push_str("function hot(a){return (a+7)^3;} let sum=0; for(let i=0;i<128;i++)sum+=hot(i);console.log(sum);");
    let mut off=page(""); off.set_jit_enabled(false); off.eval(&source,"cold.js").unwrap();
    let expected=logs(&mut off);
    let mut on=page(""); on.eval(&source,"cold.js").unwrap();
    assert_eq!(logs(&mut on),expected);
    #[cfg(all(target_arch="x86_64",target_os="linux"))]
    { assert!(on.jit_stats().compiled>=1,"{:?}",on.jit_stats()); assert!(on.jit_stats().executed>90); }
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_own_property_cache_guards_mutation_and_effects() {
    let source = r#"
        function read(o) { return o.value; }
        let o={value:1, other:2}, sum=0;
        for(let i=0;i<500;i++) { o.value=i; sum+=read(o); }
        console.log(sum);
        o.value={nested:'retained'};
        let held=read(o); o.value='replacement';
        console.log(held.nested,read(o));
        delete o.value;
        Object.setPrototypeOf(o,{value:'inherited'});
        console.log(read(o));
        let calls=0;
        Object.defineProperty(o,'value',{configurable:true,get(){calls++;return 'getter';}});
        console.log(read(o),read(o),calls);
        Object.defineProperty(o,'value',{configurable:true,writable:true,value:'data'});
        console.log(read(o));
        delete o.value; o.reused='wrong'; o.value='right';
        console.log(read(o));
        let traps=0, proxy=new Proxy(o,{get(t,k){traps++;return Reflect.get(t,k);}});
        console.log(read(proxy),read(proxy),traps);
        let revoked=Proxy.revocable(o,{}); revoked.revoke();
        try { read(revoked.proxy); } catch(e) { console.log(e.name); }
        const a=Symbol('same'), b=Symbol('same');
        let symbols={[a]:'first',[b]:'second'};
        for(let i=0;i<100;i++) { if(symbols[a]!=='first'||symbols[b]!=='second') throw Error('symbol'); }
        console.log(symbols[a],symbols[b]);
        for(let i=0;i<2000;i++) {
            let fresh=i&1?{value:i,pad:0}:{pad:0,value:i};
            if(read(fresh)!==i) throw Error('shape');
            delete fresh.value; fresh.other=i; fresh.value='changed';
            if(read(fresh)!=='changed') throw Error('reused slot');
        }
        console.log('cache guards complete');
    "#;
    let mut interpreter = page("");
    interpreter.set_jit_enabled(false);
    let before = interpreter.own_property_cache_stats().unwrap();
    interpreter.eval(source, "own-cache.js").unwrap();
    assert_eq!(interpreter.own_property_cache_stats().unwrap(), before);
    let expected = logs(&mut interpreter);
    let mut candidate = page("");
    let before = candidate.own_property_cache_stats().unwrap();
    candidate.eval(source, "own-cache.js").unwrap();
    assert_eq!(logs(&mut candidate), expected);
    let after = candidate.own_property_cache_stats().unwrap();
    assert!(after[0] > before[0] + 100, "cache must actually execute: {before:?} -> {after:?}");
    candidate.set_jit_enabled(false);
    candidate.eval("for(let i=0;i<100;i++) read(o);", "disabled-cache.js").unwrap();
    assert_eq!(candidate.own_property_cache_stats().unwrap(), after);
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_string_fast_paths_preserve_utf16_and_coercion() {
    let source = r#"
        const words=['','a','b','aa','a\0b','a\0a','é','Ā','\ud800','\udfff','😀','\uffff'];
        let result=[];
        for(const a of words) for(const b of words) {
            result.push(JSON.stringify(a+b),a<b,a<=b,a>b,a>=b,a==b,a!=b,a===b,a!==b);
        }
        console.log(JSON.stringify(result));
        let order=[];
        const left={valueOf(){order.push('left');return 'a';}};
        const right={valueOf(){order.push('right');return 'b';}};
        console.log(left+right,JSON.stringify(order));
        console.log('2'+2,'2'==2,'2'===2,'2'<10,'2'<'10');
        console.log(new String('x')+'y',new String('x')=='x');
        try { 'x'+Symbol('x'); } catch(e) { console.log(e.name); }
        try { 'x'+{valueOf(){throw Error('conversion');}}; } catch(e) { console.log(e.message); }
        let retained='a'.repeat(200), alias=retained;
        for(let i=0;i<100;i++) retained=retained+'b';
        console.log(alias.length,retained.length,alias===retained);
    "#;
    let mut off=page("");off.set_jit_enabled(false);
    let before=off.guest_fast_path_stats().unwrap();
    off.eval(source,"strings.js").unwrap();
    assert_eq!(off.guest_fast_path_stats().unwrap(),before);
    let expected=logs(&mut off);
    let mut on=page("");let before=on.guest_fast_path_stats().unwrap();
    on.eval(source,"strings.js").unwrap();
    assert_eq!(logs(&mut on),expected);
    let after=on.guest_fast_path_stats().unwrap();
    assert!(after[2]>before[2]+100 && after[3]>before[3]+100,"{before:?} -> {after:?}");
}

#[cfg(feature = "baseline-jit")]
#[test]
fn baseline_string_concat_oom_retains_inputs() {
    let source=r#"
        let kept='x'.repeat(4*1024*1024), other=kept, caught=false;
        try { let impossible=kept+other; } catch(e) { caught=true; }
        console.log(caught,kept.length,other.length,kept.charCodeAt(0));
        kept=null;other=null;
        console.log('still'+' alive');
    "#;
    for enabled in [false,true] {
        let limits=Limits {memory_bytes:64<<20,heap_bytes:8<<20,..Limits::default()};
        let mut script=Script::new(Document::new(sex_html::parse::parse(""),"http://example.test/",(410,330),clock),limits).unwrap();
        script.set_jit_enabled(enabled);
        let before=script.guest_fast_path_stats().unwrap();
        script.eval(source,"concat-oom.js").unwrap();
        assert_eq!(logs(&mut script),["0:true 4194304 4194304 120","0:still alive"]);
        let after=script.guest_fast_path_stats().unwrap();
        if enabled { assert!(after[2]>before[2]); } else { assert_eq!(after,before); }
    }
}

#[cfg(feature = "jit-profile")]
#[test]
fn elapsed_profile_attributes_text_and_byte_host_calls() {
    struct TimedPage(u64);
    impl sex_js::Page for TimedPage {
        fn call(&mut self, _: u32, _: &[&str]) -> Option<String> {
            self.0 += 7000;
            Some("ok".into())
        }
        fn call_bytes(&mut self, _: u32, _: &[&[u8]]) -> Option<Vec<u8>> {
            self.0 += 11000;
            Some(b"ok".to_vec())
        }
        fn now_ns(&mut self) -> u64 { self.0 }
    }
    let mut s = Script::new(TimedPage(0), Limits::default()).unwrap();
    let before = s.execution_profile();
    let elapsed = s.execution_ns();
    s.eval("document.getElementById('a'); fetch('/b');", "profile.js").unwrap();
    let after = s.execution_profile();
    for (op, ns) in [(2,7000), (66,11000)] {
        assert_eq!(after.calls[op] - before.calls[op], 1);
        assert_eq!(after.host_ns[op] - before.host_ns[op], ns);
    }
    assert_eq!(s.execution_ns() - elapsed, after.host_ns.iter().sum::<u64>() - before.host_ns.iter().sum::<u64>());
}

#[test]
fn selector_cache_tracks_attributes_reorder_and_inner_html() {
    let mut s=page("<div id=root><span id=a class=x>A</span><span id=b class=x>B</span></div>");
    s.eval(r#"
      const root=document.getElementById('root');
      const a=document.getElementById('a'), b=document.getElementById('b');
      const before=root.querySelectorAll('.x');
      for(let i=0;i<70;i++) root.querySelectorAll('span[data-n="'+i+'"]');
      root.insertBefore(b,a);
      console.log(root.querySelector('.x').id, before[0].id);
      b.className='y'; console.log(root.querySelector('.x').id);
      root.innerHTML='<i class="x">new</i>';
      console.log(root.querySelectorAll('.x').length,root.querySelector('.x').tagName);
      let invalid=false; try { root.querySelector('['); } catch(e) {invalid=true;}
      console.log(invalid);
    "#, "query-cache.js").unwrap();
    assert_eq!(logs(&mut s),["0:b a","0:a","0:1 I","0:true"]);
}

#[test]
fn element_matches_and_closest_test_only_the_element() {
    let mut s=page("<section class=outer><i class=x></i><b class=x></b></section>");
    s.eval(r#"
      const el=document.querySelector('i');
      console.log(el.matches('section > .x'),el.matches('b'),el.closest('.outer').tagName);
      const detached=document.createElement('i'); detached.className='x';
      console.log(detached.matches('i.x'),detached.closest('.x')===detached);
      let coercions=0; el.closest({toString(){coercions++;return '.absent';}});
      console.log(coercions);
      let errors=0; try {el.matches('[');} catch(e){errors++;} try{el.closest('[');}catch(e){errors++;}
      console.log(errors);
    "#, "matches.js").unwrap();
    assert_eq!(logs(&mut s),["0:true false SECTION","0:true true","0:1","0:2"]);
}

#[test]
fn svg_context_preserves_foreign_object_and_depth_bound() {
    use sex_html::dom::{Dom, Kind};
    use sex_js::{Page, op};
    let mut dom = Dom::new();
    let mut add = |parent, name: &str| dom.add(parent, Kind::Element { tag: name.into(), attrs: vec![] });
    let svg = add(0, "svg");
    let foreign = add(svg, "foreignObject");
    let html_link = add(foreign, "a");
    let nested = add(foreign, "svg");
    let svg_link = add(nested, "a");
    let mut parent = svg;
    for _ in 0..63 { parent = add(parent, "g"); }
    let at_bound = add(parent, "a");
    let beyond_bound = add(at_bound, "a");
    let mut doc = Document::new(dom, "http://example.test", (410, 330), clock);
    let mut context = |id: usize| doc.call(op::SVG_CONTEXT, &[&id.to_string()]);
    assert_eq!(context(html_link).as_deref(), Some("0"));
    assert_eq!(context(svg_link).as_deref(), Some("1"));
    assert_eq!(context(at_bound).as_deref(), Some("1"));
    assert_eq!(context(beyond_bound).as_deref(), Some("0"));
    doc.dom.detach(svg_link);
    assert_eq!(doc.call(op::SVG_CONTEXT, &[&svg_link.to_string()]).as_deref(), Some("0"));
    doc.dom.insert(svg, html_link, None);
    assert_eq!(doc.call(op::SVG_CONTEXT, &[&html_link.to_string()]).as_deref(), Some("1"));
}

/// Big enough for the code cache (CODE_SMALLEST in guest/sexjs.c).
fn padded(code: &str) -> String { format!("{code}\n/*{}*/", "x".repeat(4096)) }

#[test]
fn code_cache_runs_the_same_scripts_and_modules() {
    use std::{cell::RefCell, rc::Rc};
    let cache = Rc::new(RefCell::new(sex_js::CodeCache::new(16 << 20)));
    let classic = padded("var seen = (globalThis.seen || 0) + 1; function f(a) { return a * 2 + seen; }\nconsole.log('classic', f(20), typeof f, f.toString().slice(0, 10));\nfunction thrower() { throw new Error('boom'); }");
    let module = padded("import { a } from './a.js'; export const b = a + 1; console.log('module', b, import.meta.url);");
    let lib = padded("export const a = 41;");
    let files = [("http://example.test/dir/a.js", lib.as_str())];
    let mut outputs = Vec::new();
    for visit in 0..3 {
        let mut s = page("");
        s.page_mut().code_cache = Some(cache.clone());
        s.eval(&classic, "http://example.test/dir/c.js").unwrap();
        // Line numbers in stacks come back with the bytecode.
        let _ = s.eval("try { thrower() } catch (e) { console.log(e.stack.includes('c.js:3')) }", "t.js");
        run_module(&mut s, &module, "http://example.test/dir/m.js", &files).unwrap();
        // A syntax error is reported the same way, cached or not.
        assert_eq!(s.eval(&padded("var = ;"), "http://example.test/dir/bad.js"), Err(sex_js::Error::Thrown));
        outputs.push(logs(&mut s).into_iter().map(|l| l.lines().next().unwrap_or("").to_string()).collect::<Vec<_>>());
        if visit == 0 { assert!(cache.borrow().len() >= 2, "modules are kept at once"); }
    }
    assert_eq!(outputs[0], ["0:classic 41 function function f", "0:true", "0:module 42 http://example.test/dir/m.js", "2:SyntaxError: variable name expected"]);
    assert_eq!(outputs[1], outputs[0]);
    assert_eq!(outputs[2], outputs[0]);
    let c = cache.borrow();
    // The classic script is written on its second sighting and read on its third.
    assert!(c.hits >= 5, "hits {} misses {}", c.hits, c.misses);
}

#[test]
fn fetches_page_owned_blob_urls_without_network() {
    let mut s = page("");
    s.eval(r#"
        (async () => {
            const url = URL.createObjectURL(new Blob([new Uint8Array([0, 200, 42])], {type:'image/png'}));
            const all = await fetch(url + '#image');
            console.log(all.url === url, all.status, all.headers.get('content-type'), all.headers.get('content-length'), [...await all.bytes()]);
            const part = await fetch(new Request(url, {headers:{Range:'bytes=-2'}}));
            console.log(part.status, part.headers.get('content-range'), [...await part.bytes()]);
            for (const opts of [{method:'POST'}, {headers:{Range:'bytes=9-'}}]) {
                try { await fetch(url, opts); } catch (e) { console.log(e.name); }
            }
            URL.revokeObjectURL(url);
            try { await fetch(url); } catch (e) { console.log(e.name); }
        })();
    "#, "blob-fetch.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true 200 image/png 3 [0,200,42]", "0:206 bytes 1-2/3 [200,42]", "0:TypeError", "0:TypeError", "0:TypeError"]);
    assert!(s.page().fetches.is_empty());
}

#[test]
fn streams_and_fetch_bodies() {
    let mut s = page("<p>x</p>");
    s.eval(r#"
        const out = [];
        // A ReadableStream read with a reader, piped through a TransformStream, teed.
        const rs = new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); } });
        const up = rs.pipeThrough(new TransformStream({ transform(ch, c) { c.enqueue(ch.toUpperCase()); } }));
        const [l, r] = up.tee();
        (async () => {
            const got = [];
            for await (const x of l) got.push(x);
            const rd = r.getReader();
            const one = await rd.read(), two = await rd.read(), end = await rd.read();
            console.log('streams', got.join(''), one.value + two.value, end.done, rs.locked);
            // Pull-driven, with UTF-8 split across chunks.
            let n = 0;
            const bytes = new ReadableStream({ pull(c) { n < 2 ? c.enqueue(new Uint8Array(n++ ? [0xA9, 0x21] : [0x63, 0xC2])) : c.close(); } });
            let text = '';
            for await (const t of bytes.pipeThrough(new TextDecoderStream())) text += t;
            console.log('decoded', text);
            // Response made by the page.
            const made = new Response('{"k":1}', { status: 201, headers: { 'x-a': 'b' } });
            const copy = made.clone();
            console.log('made', made.status, made.ok, made.headers.get('content-type'), (await made.json()).k, made.bodyUsed, await copy.text());
            console.log('stream body', await new Response(new ReadableStream({ start(c) { c.enqueue(new Uint8Array([104, 105])); c.close(); } })).text(), new Response(null).body);
            await made.text().catch(e => console.log('again', e.constructor.name));
            // Cloning after .body was touched still reads the bytes.
            const touched = new Response('hello'); void touched.body;
            console.log('clone touched', await touched.clone().text(), await touched.text());
            // A failing transform errors the readable side too.
            const bad = new ReadableStream({ start(c) { c.enqueue('x'); } }).pipeThrough(new TransformStream({ transform() { throw new Error('nope'); } }));
            await bad.getReader().read().then(() => console.log('bad read'), e => console.log('transform', e.message));
            // An aborted pipe aborts its destination's sink.
            const ac2 = new AbortController();
            let sunk = '';
            const sink = new WritableStream({ write(ch) { sunk += ch; }, close() { sunk += '|closed'; }, abort(r) { sunk += '|abort ' + r; } });
            const p = new ReadableStream({ start(c) { c.enqueue('a'); } }).pipeTo(sink, { signal: ac2.signal });
            for (let i = 0; i < 6; i++) await null;
            ac2.abort('stop');
            await p.catch(e => console.log('pipe', e, sunk));
        })();
        // fetch: the body streams in pieces; an aborted fetch rejects.
        fetch('/videoplayback', { method: 'POST', body: new Uint8Array([1, 2, 3]) }).then(async r => {
            const reader = r.body.getReader();
            let pieces = 0, total = 0;
            for (;;) { const { value, done } = await reader.read(); if (done) break; pieces++; total += value.byteLength; }
            console.log('fetch body', r.status, pieces, total, r.bodyUsed);
        });
        const ac = new AbortController();
        fetch('/slow', { signal: ac.signal }).then(() => console.log('slow loaded'), e => console.log('slow', e.name));
        ac.abort();
        fetch(new Request('/req', { method: 'PUT', body: 'hey' })).then(r => r.arrayBuffer()).then(b => console.log('req', b.byteLength));
    "#, "t.js").unwrap();
    s.dispatch("flush").unwrap();
    let asked = std::mem::take(&mut s.page_mut().fetches);
    assert_eq!(asked.len(), 3);
    assert_eq!(s.page().fetch_aborts, [asked[1].id]);
    assert_eq!((asked[0].method.as_str(), &asked[0].body[..]), ("POST", &[1u8, 2, 3][..]));
    assert_eq!((asked[2].url.as_str(), asked[2].method.as_str(), &asked[2].body[..]), ("/req", "PUT", &b"hey"[..]));
    s.page_mut().keep_head(asked[0].id, "http://example.test/videoplayback", "content-type: application/vnd.yt-ump\r\n");
    s.page_mut().keep_body(asked[0].id, 200, vec![7; 150_000]);
    s.dispatch(&format!("fetched\t{}\t200\t150000", asked[0].id)).unwrap();
    s.page_mut().keep_body(asked[1].id, 200, vec![1; 10]);
    s.dispatch(&format!("fetched\t{}\t200\t10", asked[1].id)).unwrap();
    s.page_mut().keep_body(asked[2].id, 200, vec![1; 5]);
    s.dispatch(&format!("fetched\t{}\t200\t5", asked[2].id)).unwrap();
    for _ in 0..4 { s.dispatch("flush").unwrap(); }
    let mut l = logs(&mut s);
    l.sort();
    assert_eq!(l, [
        "0:again TypeError",
        "0:clone touched hello hello",
        "0:decoded c©!",
        "0:fetch body 200 10 150000 true",
        "0:made 201 true text/plain;charset=UTF-8 1 true {\"k\":1}",
        "0:pipe stop a|abort stop",
        "0:req 5",
        "0:slow AbortError",
        "0:stream body hi null",
        "0:streams AB AB true false",
        "0:transform nope",
    ]);
}

#[test]
fn document_position_in_one_host_call() {
    let mut s = page("<div id=a><p id=b>x<i id=c></i></p><p id=d></p></div><span id=e></span>");
    s.eval(r#"
        const $ = id => document.getElementById(id);
        const [a, b, c, d, e] = ['a', 'b', 'c', 'd', 'e'].map($);
        const text = b.firstChild, loose = document.createElement('div');
        console.log(a.compareDocumentPosition(c), c.compareDocumentPosition(a), b.compareDocumentPosition(d), d.compareDocumentPosition(b));
        console.log(text.compareDocumentPosition(c), c.compareDocumentPosition(text), e.compareDocumentPosition(c), document.compareDocumentPosition(e));
        console.log(a.compareDocumentPosition(loose) & 33, a.compareDocumentPosition(loose) === a.compareDocumentPosition(loose), b.compareDocumentPosition(b));
        console.log(a.contains(c), c.contains(a), a.contains(a), b.contains(text), a.contains(loose), a.contains(null));
        const root = e.attachShadow({ mode: 'open' });
        root.innerHTML = '<b id=in>s</b>';
        const inner = root.getElementById('in');
        console.log(e.contains(inner), root.contains(inner), e.compareDocumentPosition(inner) & 1);
        // jQuery-style sort: tree order, quickly.
        const all = [e, d, c, a, b].sort((x, y) => x.compareDocumentPosition(y) & 2 ? 1 : -1).map(n => n.id).join('');
        console.log(all);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:20 10 4 2", "0:4 2 2 20", "0:33 true 0", "0:true false true true false false", "0:false true 1", "0:abcde"]);
}

#[test]
fn id_lookup_and_small_subtree_queries_after_changes() {
    let mut s = page("<div id=a><p id=dup>1</p></div><section><p id=dup>2</p><a href=#x>x</a></section>");
    s.eval(r#"
        const a = document.getElementById('a');
        // A later duplicate moved before the first one wins: tree order, not age.
        a.before(document.querySelector('section'));
        console.log(document.getElementById('dup').textContent, document.getElementById('nope'));
        const loose = document.createElement('div');
        loose.innerHTML = '<span id=in><a>1</a><a>2</a></span>';
        console.log(document.getElementById('in'), loose.querySelectorAll('*').length, loose.querySelectorAll('a').length);
        document.body.appendChild(loose);
        console.log(document.getElementById('in') === loose.firstChild, loose.querySelectorAll('a').length, document.querySelectorAll('a').length);
        loose.firstChild.id = 'renamed';
        console.log(document.getElementById('in'), document.getElementById('renamed') === loose.firstChild);
    "#, "t.js").unwrap();
    assert_eq!(logs(&mut s), ["0:2 null", "0:null 3 2", "0:true 2 3", "0:null true"]);
}

#[test]
fn seeked_reports_the_asked_time() {
    let mut s = page("<video id=v></video>");
    s.eval(r#"
        const v = document.getElementById('v');
        v.addEventListener('seeked', () => console.log('seeked', v.currentTime, v.seeking));
        v.addEventListener('timeupdate', () => console.log('time', v.currentTime));
        v.currentTime = 6;
        console.log('id', v._id);
    "#, "t.js").unwrap();
    let id = logs(&mut s)[0].trim_start_matches("0:id ").to_string();
    s.dispatch(&format!("media\t{id}\tseeked,timeupdate\t6.12\t10\t0\t0\t320\t240\t4")).unwrap();
    assert_eq!(logs(&mut s), ["0:seeked 6 false", "0:time 6.12"]);
}

#[test]
fn code_cache_saved_entries_come_back_after_a_restart_for_the_same_site_only() {
    use sex_js::code_cache::{decode, encode};
    use std::{cell::RefCell, rc::Rc};
    let classic = padded("function g(a) { return a + 1; }\nconsole.log('g', g(1));");
    let module = padded("export const v = 7; console.log('m', v);");
    let visit = |cache: &Rc<RefCell<sex_js::CodeCache>>| {
        let mut s = page("");
        s.page_mut().code_cache = Some(cache.clone());
        s.eval(&classic, "http://site.test/c.js").unwrap();
        run_module(&mut s, &module, "http://site.test/m.js", &[]).unwrap();
        logs(&mut s)
    };
    // First run: the module is written at once, the classic script only noted as seen.
    let first = Rc::new(RefCell::new(sex_js::CodeCache::new(16 << 20)));
    first.borrow_mut().set_partition(b"http://site.test");
    first.borrow_mut().persist = true;
    let out = visit(&first);
    let fresh = first.borrow_mut().take_fresh();
    let seen = first.borrow_mut().take_seen();
    assert_eq!((fresh.len(), seen.len()), (1, 1));
    assert!(!first.borrow().has_fresh());
    let saved: Vec<_> = fresh.iter().map(|(k, c)| (*k, encode(k, c))).collect();

    // Second run of the browser, same site: saved entries are found, and the classic
    // script seen last run is written now.
    let restart = |origin: &[u8]| {
        let c = Rc::new(RefCell::new(sex_js::CodeCache::new(16 << 20)));
        c.borrow_mut().set_partition(origin);
        c.borrow_mut().persist = true;
        for (k, s) in &saved { c.borrow_mut().insert_loaded(*k, decode(k, s).unwrap()); }
        for k in &seen { c.borrow_mut().insert_seen(*k); }
        c
    };
    let second = restart(b"http://site.test");
    assert_eq!(visit(&second), out);
    assert!(second.borrow().hits >= 1, "the module came back from storage");
    assert_eq!(second.borrow_mut().take_fresh().len(), 1, "the classic script is written on its second sighting");

    // Another site never finds the first site's bytecode.
    let other = restart(b"http://other.test");
    assert_eq!(visit(&other), out);
    assert_eq!(other.borrow().hits, first.borrow().hits, "as cold as the very first run");
    let own = other.borrow_mut().take_fresh();
    assert!(!own.is_empty() && own.iter().all(|(k, _)| saved.iter().all(|(s, _)| s != k)), "its own entries, under its own keys");
}

#[test]
fn youtube_playback_unblockers() {
    let mut s = page("<video id=v></video>");
    s.eval(r#"
        console.log('ua', navigator.userAgent);
        const pol = window.trustedTypes.createPolicy('default', {
            createHTML: x => x,
            createScript: x => x,
            createScriptURL: x => x,
        });
        const h = pol.createHTML('<b>ok</b>');
        const sc = pol.createScript('1+1');
        const u = pol.createScriptURL('https://example.test/a.js');
        console.log('tt', window.trustedTypes.defaultPolicy === pol,
            window.trustedTypes.isHTML(h), window.trustedTypes.isScript(sc), window.trustedTypes.isScriptURL(u),
            window.trustedTypes.isHTML('plain'), String(h), String(u));
        const v = document.getElementById('v');
        console.log('cpt',
            v.canPlayType('video/mp4; codecs="avc1.42E01E, mp4a.40.2"'),
            v.canPlayType('video/webm; codecs="vp9, opus"'),
            v.canPlayType('video/mp4'),
            v.canPlayType('video/mp4; codecs="hev1.1.6.L93.B0"'));
        const ms = new MediaSource();
        v.srcObject = ms;
        console.log('srcObj', v.srcObject === ms, v._ms === ms, v._id);
        fetch('https://api.example.test/v1', { method: 'POST', credentials: 'include', headers: { 'Content-Type': 'application/json' }, body: '{}' });
        const x = new XMLHttpRequest();
        x.withCredentials = true;
        x.open('GET', 'https://cdn.example.test/seg');
        x.send();
    "#, "yt.js").unwrap();
    let out = logs(&mut s);
    assert_eq!(out[0], "0:ua Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36");
    assert_eq!(out[1], "0:tt true true true true false <b>ok</b> https://example.test/a.js");
    assert_eq!(out[2], "0:cpt probably probably maybe ");
    assert!(out[3].starts_with("0:srcObj true true "), "got {}", out[3]);
    let id = out[3].split_whitespace().last().unwrap().to_string();
    assert_eq!(s.page().fetches.len(), 2);
    assert!(s.page().fetches[0].credentials);
    assert!(s.page().fetches[1].credentials);
    s.dispatch(&format!("media\t{id}\ttimeupdate\t1.5\t60\t0\t0\t1280\t720\t4\t45")).unwrap();
    s.eval("console.log('q', document.getElementById('v').getVideoPlaybackQuality().totalVideoFrames);", "q.js").unwrap();
    assert_eq!(logs(&mut s), ["0:q 45"]);
}

#[test]
fn mse_bootstrap_trace_reaches_first_append() {
    let mut s = page("<video id=v></video>");
    s.eval(r#"
        const v = document.getElementById('v');
        MediaSource.isTypeSupported('video/mp4; codecs="av01.0.05M.08"');
        const ms = new MediaSource();
        v.src = URL.createObjectURL(ms);
        ms.addEventListener('sourceopen', () => {
            const b = ms.addSourceBuffer('video/mp4; codecs="av01.0.05M.08"');
            b.appendBuffer(new Uint8Array([1, 2, 3]));
        });
    "#, "mse-probe.js").unwrap();
    s.dispatch("tick").unwrap();
    let stages: Vec<_> = s.page().mse_trace.iter().map(|(stage, _)| stage.as_str()).collect();
    assert_eq!(stages, ["type-yes", "construct", "object-url", "attach", "sourceopen", "add", "append"]);
    assert!(s.page().media.iter().any(|(_, verb, _)| verb == "mse"));
    assert_eq!(s.page().media_bytes.len(), 1);
}


#[test]
fn url_search_params_iterators_follow_the_live_query() {
    let mut s = page("");
    s.eval(r#"
        const url = new URL('https://example.test/?a=1&b=2');
        const p = url.searchParams;
        const entries = p[Symbol.iterator](), keys = p.keys(), values = p.values();
        entries.next().value[1] = 'changed';
        console.log(p.get('a'), keys.next().value, values.next().value);
        url.search = '?u=3&v=4';
        console.log(entries.next().value.join('='), keys.next().value, values.next().value);
        p.append('w', '5');
        console.log(entries.next().value.join('='), keys.next().value, values.next().value);
        const seen = [], receiver = {};
        p.forEach(function(value, key, owner) {
            seen.push(key + value);
            if (this !== receiver || owner !== p) throw Error('callback arguments');
            if (key === 'u') owner.delete('v');
        }, receiver);
        console.log(seen.join(','));
    "#, "url-iteration.js").unwrap();
    assert_eq!(logs(&mut s), ["0:1 a 1", "0:v=4 v 4", "0:w=5 w 5", "0:u3,w5"]);
}

#[test]
fn page_can_call_wasm_with_a_js_import_and_observe_memory() {
    let mut s = page("<body></body>");
    // One imported function. bump() stores its result at offset zero and returns it.
    s.eval(r#"
      const moduleBytes = Uint8Array.from(atob("AGFzbQEAAAABCgJgAX8Bf2AAAX8CDAEDZW52BHN0ZXAAAAMCAQEFAwEAAQcRAgZtZW1vcnkCAARidW1wAAEKFQETAEEAQQAoAgAQADYCAEEAKAIACw=="), c => c.charCodeAt(0));
      const module = new WebAssembly.Module(moduleBytes);
      const instance = new WebAssembly.Instance(module, {env:{step:x=>x+1}});
      const view = new Uint32Array(instance.exports.memory.buffer);
      view[0] = 41;
      console.log(WebAssembly.validate(moduleBytes), instance.exports.bump(), view[0]);
    "#, "wasm.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true 42 42"]);
}

#[test]
fn game_keys_stay_down_until_release() {
    let mut s = page("<body></body>");
    s.eval("for(const type of ['keydown','keyup']) window.addEventListener(type,e=>console.log(e.type,e.code,e.repeat))","keys.js").unwrap();
    for event in ["keydown","keydown","keyup","keyup"] {
        s.dispatch(&format!("key\t{event}\tw\tKeyW\t0")).unwrap();
    }
    assert_eq!(logs(&mut s), ["0:keydown KeyW false","0:keydown KeyW true","0:keyup KeyW false"]);
}

#[test]
fn civil_dates_and_timer_durations_use_distinct_origins() {
    let mut doc = Document::new(sex_html::parse::parse("<body></body>"), "", (32, 32), || 5_000_000);
    doc.clock_epoch_ns = 1_800_000_000_000_000_000;
    let mut s = Script::new(doc, Limits::default()).unwrap();
    s.eval("console.log(Date.now(),new Date().getTime(),performance.now())","clock.js").unwrap();
    assert_eq!(logs(&mut s), ["0:1800000000005 1800000000005 0"]);
}

#[test]
fn timer_bursts_yield_to_io_and_preserve_order() {
    let mut s = page("");
    s.eval("for(let i=0;i<40;i++) setTimeout(()=>console.log(i),0)", "timers.js").unwrap();
    s.dispatch("tick").unwrap();
    let mut seen = logs(&mut s);
    assert!(!seen.is_empty() && seen.len() < 40);
    for _ in 0..40 {
        s.dispatch("tick").unwrap();
        seen.extend(logs(&mut s));
        if seen.len() == 40 { break; }
    }
    assert_eq!(seen, (0..40).map(|i| format!("0:{i}")).collect::<Vec<_>>());
}

#[test]
fn exported_wasm_table_preserves_retrieved_functions_after_mutation() {
    let mut s = page("");
    s.eval(r#"
      const bytes = Uint8Array.from(atob("AGFzbQEAAAABBgFgAX8BfwMCAQAEBQFwAQIEBxECCGRpc3BhdGNoAQACaWQAAAkHAQBBAAsBAAoGAQQAIAAL"), c => c.charCodeAt(0));
      const {dispatch,id} = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
      const saved = dispatch.get(0);
      dispatch.set(0,null);
      const oldSize = dispatch.grow(1,saved);
      dispatch.set(1,id);
      console.log(dispatch instanceof WebAssembly.Table, oldSize, dispatch.length,
                  dispatch.get(0), saved(3), dispatch.get(1)(4), dispatch.get(2)(5));
    "#, "table.js").unwrap();
    assert_eq!(logs(&mut s), ["0:true 2 3 null 3 4 5"]);
}

#[test]
fn stop_hook_ends_a_running_script_and_the_page_lives_on() {
    use std::sync::atomic::{AtomicU32, Ordering};
    static ASKED: AtomicU32 = AtomicU32::new(0);
    // Says yes from the third time the engine looks, as a Stop pressed mid-script would.
    fn stop() -> bool { ASKED.fetch_add(1, Ordering::Relaxed) >= 2 }
    let mut s = page("");
    s.page_mut().stop = Some(stop);
    let began = std::time::Instant::now();
    let r = s.eval("globalThis.reached = 1; for (;;) {} ", "forever.js");
    assert!(matches!(r, Err(sex_js::Error::Thrown)), "the loop ends as a thrown script");
    assert!(began.elapsed().as_secs() < 5, "long before the 10 s budget");
    s.page_mut().stop = None;
    s.eval("console.log('alive ' + globalThis.reached)", "after.js").expect("the engine still runs scripts");
    assert_eq!(logs(&mut s).last().map(String::as_str), Some("0:alive 1"));
}
