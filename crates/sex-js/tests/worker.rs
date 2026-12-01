// SPDX-License-Identifier: GPL-3.0-only
use sex_js::{Document, Limits, Script};
use std::{sync::OnceLock, time::Instant};
fn clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}
fn page() -> Script<Document> {
    Script::new(
        Document::new(
            sex_html::parse::parse("<body></body>"),
            "https://workers.test/",
            (200, 200),
            clock,
        ),
        Limits::default(),
    )
    .unwrap()
}
fn drain(s: &mut Script<Document>) -> Vec<String> {
    for _ in 0..10 {
        s.dispatch("tick").unwrap();
    }
    s.page_mut().log.drain(..).map(|(_, text)| text).collect()
}
#[test]
fn worker_binary_transfer_isolated_and_asynchronous() {
    let mut s = page();
    s.eval(r#"
      globalThis.privateOnPage = 4;
      const blob = new Blob([`
        onmessage = ({data}) => {
          const b = data.bytes;
          b[0] += 5;
          const answer = {bytes:b, shared:data === data.loop, env:[typeof document, typeof window,
            typeof privateOnPage, typeof __host, self === globalThis, name, typeof WebAssembly.Module].join(',')};
          postMessage(answer,[b.buffer]);
          postMessage(b.byteLength);
          close();
        }
      `]);
      const url=URL.createObjectURL(blob), w=new Worker(url,{name:'mesh'});
      URL.revokeObjectURL(url);
      w.onmessage=e=>console.log(typeof e.data === 'number' ? 'detached:'+e.data :
        e.data.env+':'+e.data.shared+':'+e.data.bytes[0]);
      w.onerror=e=>console.log('error:'+e.message);
      const bytes = new Uint8Array([37,2]), data = {bytes}; data.loop=data;
      w.postMessage(data,[bytes.buffer]);
      console.log('caller:'+bytes.byteLength);
    "#,"test.js").unwrap();
    assert_eq!(s.page().log[0].1, "caller:0");
    assert_eq!(
        drain(&mut s),
        [
            "caller:0",
            "undefined,undefined,undefined,undefined,true,mesh,function:true:42",
            "detached:0"
        ]
    );
}
#[test]
fn termination_errors_and_limits() {
    let mut s = page();
    s.eval(r#"
      const make = src=>new Worker(URL.createObjectURL(new Blob([src])));
      const gone=make("postMessage('late')"); gone.onmessage=()=>console.log('unexpected'); gone.terminate();
      const bad=make("throw new Error('boom')"); bad.onerror=e=>console.log('failure:'+e.message.includes('boom'));
      const blocked=make("while(true){}"); blocked.onerror=e=>console.log('interrupted');
      const idle=Array.from({length:6},()=>make(''));
      try {make('1')} catch(e){console.log(e.name)}
      for (const worker of idle) worker.terminate();
      try {new Worker('https://workers.test/a.js')} catch(e){console.log(e.name)}
    "#,"test.js").unwrap();
    let mut log = drain(&mut s);
    log.sort();
    assert_eq!(
        log,
        [
            "QuotaExceededError",
            "SecurityError",
            "failure:true",
            "interrupted"
        ]
    );
}

#[test]
fn terminate_an_active_worker_between_instruction_slices() {
    let mut s = page();
    s.eval(r#"
      const w = new Worker(URL.createObjectURL(new Blob([
        "onmessage=()=>{ postMessage('running'); for (;;) {} };"
      ])));
      w.onmessage = e => { console.log(e.data); w.terminate(); setTimeout(()=>console.log('page resumed'),0); };
      w.onerror = e => console.log(e.message);
      w.postMessage(null);
    "#, "test.js").unwrap();
    assert_eq!(drain(&mut s), ["running", "page resumed"]);
}
