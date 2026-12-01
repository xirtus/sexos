#!/usr/bin/env python3
"""Run the current Metaspace module graph in sex-web's host page harness.

The public access declaration is replaced only inside the local harness so the
engine can be exercised without creating or changing a Passport account.
Requires network access and a host Rust toolchain.
"""

import concurrent.futures
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

SITE = "https://metaspace.xirtus.com/"
BASE = SITE + "xmetaspace/metaspace/"
IMPORTS = {
    "three": BASE + "vendor/three/build/three.module.js",
    "three/webgpu": BASE + "vendor/three/build/three.webgpu.js",
    "three/tsl": BASE + "vendor/three/build/three.tsl.js",
    "three/addons/": BASE + "vendor/three/examples/jsm/",
}
SPEC = re.compile(r'''(?:\bimport\s*(?:[^;'"()]*?\bfrom\s*)?|\bexport\s+[^;'"()]*?\bfrom\s*)['"]([^'"]+)['"]''')


def download(root: pathlib.Path, url: str) -> list[str]:
    with urllib.request.urlopen(url, timeout=20) as response:
        body = response.read()
    path = urllib.parse.urlparse(url).path.lstrip("/") or "index.html"
    target = root / "metaspace.xirtus.com" / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(body)
    return SPEC.findall(body.decode("utf-8", "replace"))


def resolve(base: str, spec: str) -> str:
    if spec in IMPORTS:
        return IMPORTS[spec]
    for prefix, value in IMPORTS.items():
        if prefix.endswith("/") and spec.startswith(prefix):
            return value + spec[len(prefix):]
    return urllib.parse.urljoin(base, spec)


def main() -> int:
    repo = pathlib.Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix="metaspace-gate-") as temporary:
        root = pathlib.Path(temporary)
        pending = {SITE, BASE + "ui/access-gate.js", BASE + "core/engine.js"}
        seen: set[str] = set()
        with concurrent.futures.ThreadPoolExecutor(max_workers=16) as pool:
            while pending:
                batch = sorted(pending - seen)
                pending = set()
                if not batch:
                    break
                seen.update(batch)
                for url, specs in zip(batch, pool.map(lambda u: download(root, u), batch)):
                    pending.update(target for spec in specs
                                   if (target := resolve(url, spec)).startswith(SITE) and target not in seen)
        pre = root / "access-pre.js"
        pre.write_text("""localStorage.setItem('xmeta-access-confirmed','1');
const originalFetch = fetch;
globalThis.fetch = (url, options) => String(url).endsWith('/v1/access')
  ? Promise.resolve(new Response(JSON.stringify({allowed:true}), {status:200, headers:{'content-type':'application/json'}}))
  : originalFetch(url, options);
""")
        probe = root / "render-evidence.js"
        probe.write_text("""(() => {
  const debug = globalThis.__MS_DEBUG;
  const info = debug?.renderer()?.info;
  const ready = globalThis.__METASPACE_READY === true;
  const children = debug?.scene()?.children.length ?? "unavailable";
  const frame = info?.render.frame ?? "unavailable";
  const calls = info?.render.calls ?? "unavailable";
  console.log(`METASPACE_RENDER ready=${ready} children=${children} frame=${frame} calls=${calls}`);
})();
""")
        command = ["cargo", "run", "-q", "-p", "sex-web", "--example", "site", "--", str(root), SITE]
        env = {**os.environ, "SITE_PRE": str(pre), "SITE_EVAL": str(probe),
               "SITE_LIVE": "1", "SITE_TICKS": "120", "SITE_LINES": "24"}
        result = subprocess.run(command, cwd=repo, env=env,
                                text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=180)
        log = result.stdout
        print(f"Metaspace modules downloaded: {len(seen) - 1}")
        for line in log.splitlines():
            if "console " in line or "scripts took" in line or "ran module" in line:
                print(line)
        rendered = re.search(r"^console 0: METASPACE_RENDER ready=true children=[1-9]\d* "
                             r"frame=[1-9]\d* calls=[1-9]\d*$", log, re.MULTILINE)
        ok = (result.returncode == 0 and rendered is not None
              and "InternalError: interrupted" not in log and "console 2:" not in log)
        if result.returncode:
            print(log[-4000:], file=sys.stderr)
        print("METASPACE_GATE=" + ("PASS" if ok else "FAIL"))
        return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
