#!/usr/bin/env python3
"""Linux host comparison for Zebra's persistent pool plus one connection thread.

Run with the pinned host Zebra binary and a GGUF. The listener's new request
threads inherit its affinity. Compare a request sharing a pool CPU with one
using the free CPU while the model, pool, prompt and requested tokens stay fixed.
Decode rate spans the first through last text events when every generated token
has a separate event. Request throughput spans submission through the final
[DONE] marker, including prompt processing.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import socket
import statistics
import subprocess
import time
import urllib.request


def generate(port, tokens):
    body = dict(prompt="Once upon a time", max_tokens=tokens, temperature=0, seed=42,
                draft=0, stream=True)
    request = urllib.request.Request(f"http://127.0.0.1:{port}/v1/completions",
                                     data=json.dumps(body).encode(),
                                     headers={"Content-Type": "application/json"})
    pieces = []
    first = last = count = None
    start = time.monotonic()
    with urllib.request.urlopen(request, timeout=180) as response:
        for line in response:
            if not line.startswith(b"data: "):
                continue
            event = line[6:].strip()
            if event == b"[DONE]":
                end = time.monotonic()
                break
            chunk = json.loads(event)
            if text := chunk["choices"][0].get("text"):
                last = time.monotonic()
                if first is None:
                    first = last
                pieces.append(text)
            if usage := chunk.get("usage"):
                count = usage["completion_tokens"]
        else:
            raise RuntimeError("stream closed before [DONE]")
    if first is None or count is None or count <= 1 or end <= start:
        raise RuntimeError("need generated text and at least two completion tokens")
    digest = hashlib.sha256("".join(pieces).encode()).hexdigest()
    # Zebra can hold back incomplete UTF-8 or markup. In that case the client
    # cannot infer individual token times, but whole-request throughput is valid.
    rate = (count - 1) / (last - first) if len(pieces) == count and last > first else None
    return dict(tokens=count, text_sha256=digest, tokens_per_s=rate,
                request_tokens_per_s=count / (end - start))


def compare(args):
    cpus = sorted(os.sched_getaffinity(0))
    if not 2 <= args.threads <= len(cpus):
        raise ValueError(f"--threads must be between 2 and {len(cpus)}")
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    server = subprocess.Popen([args.zebra, "serve", args.model, "-t", str(args.threads),
                               "-c", "512", "--host", "127.0.0.1", "--port", str(port)])
    try:
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline and server.poll() is None:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=1) as r:
                    if json.load(r) == {"status": "ok"}:
                        break
            except OSError:
                time.sleep(0.1)
        else:
            raise RuntimeError(f"server did not start (exit {server.poll()})")
        # The health request just returned. Its handler can still be logging its exit.
        tasks = Path(f"/proc/{server.pid}/task")
        deadline = time.monotonic() + 5
        while True:
            workers = sorted(int(t.name) for t in tasks.iterdir() if int(t.name) != server.pid)
            if len(workers) == args.threads - 1:
                break
            if time.monotonic() > deadline:
                raise RuntimeError(f"unexpected number of pool workers: {workers}")
            time.sleep(0.01)
        for worker, cpu in zip(workers, cpus[1:]):
            os.sched_setaffinity(worker, {cpu})
        os.sched_setaffinity(server.pid, {cpus[0]})
        warm = generate(port, args.tokens)
        samples = {"shared": [], "free": []}
        request_samples = {"shared": [], "free": []}
        for round_number in range(args.repeats):
            order = ["shared", "free"] if round_number % 2 == 0 else ["free", "shared"]
            for placement in order:
                cpu = cpus[1] if placement == "shared" else cpus[0]
                os.sched_setaffinity(server.pid, {cpu})
                result = generate(port, args.tokens)
                if (result["tokens"], result["text_sha256"]) != (warm["tokens"], warm["text_sha256"]):
                    raise RuntimeError(f"greedy output changed: {result}")
                samples[placement].append(result["tokens_per_s"])
                request_samples[placement].append(result["request_tokens_per_s"])
        return dict(threads=args.threads, worker_cpus=cpus[1:args.threads], free_cpu=cpus[0],
                    shared_cpu=cpus[1], tokens=warm["tokens"], text_sha256=warm["text_sha256"],
                    tokens_per_s=samples,
                    median_tokens_per_s={k: statistics.median(v) if None not in v else None
                                         for k, v in samples.items()},
                    request_tokens_per_s=request_samples,
                    median_request_tokens_per_s={k: statistics.median(v) for k, v in request_samples.items()})
    finally:
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zebra", type=lambda p: Path(p).resolve(strict=True))
    parser.add_argument("model", type=Path)
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument("--tokens", type=int, default=24)
    parser.add_argument("--repeats", type=int, default=3)
    args = parser.parse_args()
    if args.repeats < 1 or args.tokens < 2:
        parser.error("need at least one repeat and two tokens")
    print(json.dumps(compare(args), indent=2))
