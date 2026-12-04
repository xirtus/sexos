#!/usr/bin/env python3
"""Export bounded R535 display setup controls without EDID/sink controls.

Reads startup HDMI/RPC snapshots only. RM_ALLOC request/reply wire bytes are
not selected by the pinned RPC recorder; local alloc markers are reported as
such rather than fabricated into wire evidence.
"""
import argparse
import hashlib
import json
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "worker"))
from decode_hdmi import decode as decode_hdmi  # noqa: E402
from decode_rpc import decode as decode_rpc  # noqa: E402

WRITE_INST = 0x20800A49
CHANNEL_PB = 0x20800A58
RPC_HEADER = struct.Struct("<8sIIII")
RPC_RECORD = struct.Struct("<QIIII")
WIRE_HEADER = struct.Struct("<8I")
CONTROL = struct.Struct("<6I")


def hx(v):
    return f"0x{v:08x}"


def params(command, body):
    if command == WRITE_INST:
        if len(body) != 24:
            raise ValueError("bad WRITE_INST_MEM parameter size")
        address, size, space, cache = struct.unpack("<QQII", body)
        return {"instMemPhysAddr": hx(address), "instMemSize": hx(size),
                "instMemAddrSpace": space, "instMemCpuCacheAttr": cache}
    if len(body) != 40:
        raise ValueError("bad CHANNEL_PUSHBUFFER parameter size")
    space, pad, address, limit, snoop, klass, instance, valid = struct.unpack("<IIQQIIII", body)
    if pad:
        raise ValueError("unexpected CHANNEL_PUSHBUFFER alignment word")
    return {"addressSpace": space, "physicalAddr": hx(address),
            "limit": hx(limit), "cacheSnoop": snoop, "hclass": hx(klass),
            "channelInstance": instance, "valid": valid}


def selected_rpc(raw):
    output = []
    offset = RPC_HEADER.size
    while offset < len(raw):
        start = offset
        ns, kind, function, original, captured = RPC_RECORD.unpack_from(raw, offset)
        offset += RPC_RECORD.size
        wire = raw[offset:offset + captured]
        offset += captured
        if kind not in (1, 2) or function != 76:
            continue
        if len(wire) < WIRE_HEADER.size + CONTROL.size:
            continue
        version, signature, length, wire_function, result, private, sequence, reserved = WIRE_HEADER.unpack_from(wire)
        hclient, hobject, command, status, nparams, flags = CONTROL.unpack_from(wire, WIRE_HEADER.size)
        if command not in (WRITE_INST, CHANNEL_PB):
            continue
        body = wire[WIRE_HEADER.size + CONTROL.size:]
        if original != captured or nparams != len(body) or wire_function != 76 or status or flags:
            raise ValueError(f"invalid selected RPC at {start}")
        output.append({"record_offset": start, "monotonic_ns": ns,
                       "kind": "request" if kind == 1 else "reply",
                       "wire_version": hx(version), "wire_signature": hx(signature),
                       "wire_length": length, "wire_function": wire_function,
                       "wire_result": hx(result), "wire_result_private": hx(private),
                       "wire_sequence": sequence, "wire_reserved": hx(reserved),
                       "hClient": hx(hclient), "hObject": hx(hobject),
                       "command": hx(command), "control_status": status,
                       "paramsSize": nparams, "control_flags": flags,
                       "params_start": start + RPC_RECORD.size + WIRE_HEADER.size + CONTROL.size,
                       "params_end_exclusive": offset,
                       "params_sha256": hashlib.sha256(body).hexdigest(),
                       "params_hex": body.hex(), "fields": params(command, body)})
    return output


def local_record(e):
    body = bytes.fromhex(e["payload_hex"])
    out = {"record_offset": e["offset"], "monotonic_ns": e["monotonic_ns"],
           "class": hx(e["class"]), "channel": e["channel"],
           "a": hx(e["a"]), "b": hx(e["b"]), "c": hx(e["c"]), "d": hx(e["d"]),
           "payload_start": e["offset"] + 48,
           "payload_end_exclusive": e["offset"] + 48 + len(body),
           "payload_sha256": hashlib.sha256(body).hexdigest(),
           "payload_hex": body.hex()}
    if e["a"] in (WRITE_INST, CHANNEL_PB) and e["b"] == 0:
        out["fields"] = params(e["a"], body)
    if e["a"] == 0x103 and e["b"] == 0 and e["class"] == 0xC67D:
        if len(body) != 32:
            raise ValueError("bad core channel allocation params")
        channel, buffer, notifier, put, control, flags = struct.unpack("<IIIIQI", body[:28])
        out["local_dma_alloc_fields"] = {
            "channelInstance": channel, "hObjectBuffer": hx(buffer),
            "hObjectNotify": hx(notifier), "offset": put,
            "pControl": hx(control), "flags": flags,
            "trailing_padding_hex": body[28:].hex()}
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("bundle", type=Path)
    args = parser.parse_args()
    hdmi_path = args.bundle / "startup/hdmi.bin"
    rpc_path = args.bundle / "startup/rpc.bin"
    hdmi = decode_hdmi(hdmi_path, False)
    rpc_raw = rpc_path.read_bytes()
    rpc = decode_rpc(rpc_raw)
    if hdmi["dropped"] or hdmi["truncated"] or rpc["dropped_records"] or rpc["truncated_records"]:
        raise ValueError("startup recorder loss")
    local = [local_record(e) for e in hdmi["events"] if e["kind"] == "rm" and
             (e["a"] in (WRITE_INST, CHANNEL_PB) or e["a"] == 0x103 and
              (e["b"] in (2, 3, 4) or e["class"] == 0xC67D))]
    wire = selected_rpc(rpc_raw)
    req = [x for x in wire if x["kind"] == "request"]
    rep = [x for x in wire if x["kind"] == "reply"]
    observed_local = [x for x in local if x["a"] in (hx(WRITE_INST), hx(CHANNEL_PB)) and x["b"] == hx(0)]
    if len(req) != len(rep) or len(req) != len(observed_local):
        raise ValueError("selected local/wire control count mismatch")
    for a, b, c in zip(req, rep, observed_local):
        if (a["command"], a["params_sha256"]) != (b["command"], b["params_sha256"]) or \
           (a["command"], a["params_sha256"]) != (c["a"], c["payload_sha256"]):
            raise ValueError("local/request/reply mismatch")
        if a["wire_result"] != hx(0xffffffff) or b["wire_result"] != hx(0):
            raise ValueError("unexpected request/reply wire result")
    print(json.dumps({"boot_id": args.bundle.name,
                      "hdmi_sha256": hdmi["snapshot_sha256"],
                      "rpc_sha256": rpc["snapshot_sha256"],
                      "hdmi_records": hdmi["records"], "rpc_records": len(rpc["records"]),
                      "dropped": 0, "truncated": 0,
                      "selected_control_pairs": len(req),
                      "local_rm_records": local, "wire_control_records": wire,
                      "rm_alloc_wire_request_reply": "UNOBSERVED_by_selected_RPC_recorder",
                      "pbclient_register_or_field": "UNOBSERVED_by_this_recorder"},
                     indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
