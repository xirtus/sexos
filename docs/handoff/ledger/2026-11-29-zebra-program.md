# 2026-11-29: Zebra runs on SexOS as an ordinary program

Zebra (Zero External Binary Rust AI) is SexOS's own LLM engine, in its own repository
github.com/xirtus/Zebra (GPL-3.0-only, no dependencies, no C/C++). This is its stage Z3:
the same runner as on Linux, macOS and Windows, built for `x86_64-sex-std.json`.

- `apps/zebra` (package `sex-zebra`, program and command `zebra`) is
  `zebra_cli::main()` plus `sex_std`. The engine is pinned by commit in its Cargo.toml.
  Stage `build_zebra` puts it at `iso_root/programs/zebra` (about 1 MB).
- Commands (run in Spindle; the network ones need `+net`):
  - `run +net zebra pull http://HOST:PORT/PATH NAME.gguf`: streams a model over plain
    HTTP into the program's folder, deleting any older file first. From the Mac:
    `python3 -m http.server 8000` in the folder holding the GGUF (or an Ollama blob).
  - `run zebra info NAME.gguf`
  - `run zebra run NAME.gguf -p "PROMPT" -n 64`
  - `run +net zebra serve NAME.gguf [--host H] [--port 8080] [-c CTX] [-t THREADS]`:
    the OpenAI-compatible API (`/v1/chat/completions` with streaming and tools,
    `/v1/completions`, `/v1/models`, `/health`) on 127.0.0.1:8080 by default, which is
    Vegavis's default endpoint. The model id is the file name without `.gguf`.
  - `run zebra bench -t N`: matvec throughput per weight format.
- CPU path: AVX2+FMA(+F16C) chosen at run time from CPUID and XCR0. The program target
  stays `-mmx,+sse,+sse2`; the kernels use `#[target_feature]`, so nothing else in the
  program needs AVX. AVX-512 VNNI is Zebra's Z2.
- The model is read into the heap with `std::fs::read` (Files' READ in IO_MAX pieces).
  A 2 GB model needs 2 GB of the program's window. Zero-copy mapping from sexfs is Z4,
  an ABI change still to design.
- Gate `scripts/program_zebra_gate.py` (CI step "Zebra LLM engine"): pulls Zebra's
  tiny-llama fixture from a host file server, checks the bytes, runs `info`, then
  `serve` behind a forwarded port: health, models, greedy completion twice (same text,
  the second from the prompt cache), chat, and a streamed chat ending in `[DONE]`.
- No kernel or ABI change.
