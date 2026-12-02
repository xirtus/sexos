#!/usr/bin/env python3
"""Compare bounded, exact-ABI GA104 R535 copy captures offline."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import sys


PHASES = ("allocate", "map", "enable", "submit", "complete", "retire")
RPC_HEADER = struct.Struct("<8I")
RPC_MAX_SIZE = 65536 - 48
V4_HEADER = re.compile(
    r"gsp:msg fn:(\d+) len:0x([0-9a-f]+)/0x([0-9a-f]+) "
    r"res:0x([0-9a-f]+) resp:0x([0-9a-f]+)"
)
V4_ROW = re.compile(r"\bmsg: ([0-9a-f]{8}): (.*)$")
HEX = re.compile(r"(?:[0-9a-fA-F]{2})+")


class InvalidTrace(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise InvalidTrace(message)


def integer(value, name, minimum=0):
    require(type(value) is int and value >= minimum, f"invalid {name}")
    return value


def object_pairs(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def bad_constant(value):
    raise InvalidTrace(f"invalid JSON constant {value}")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read_copy(path):
    source = path.read_bytes()
    trace = json.loads(source, object_pairs_hook=object_pairs, parse_constant=bad_constant)
    require(isinstance(trace, dict), "capture must be a JSON object")
    require(trace.get("schema") == "x17-r535-copy-v1", "expected a copy capture, with schema x17-r535-copy-v1")
    identity = trace["identity"]
    require(isinstance(identity, dict), "invalid capture identity")
    require(identity["driver"] in ("linux", "sexos"), "invalid driver")
    require(identity["gpu"] == "10de:24dd" and identity["gsp"] == "535.113.01", "expected GA104M and GSP 535.113.01")
    for key in ("abi", "workload", "boot_id", "probe"):
        require(isinstance(identity[key], str) and identity[key].strip(), f"missing identity {key}")
    for key in ("firmware_sha256", "vbios_sha256"):
        value = identity[key]
        require(isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value), f"invalid identity {key}")

    coverage = trace["coverage"]
    require(isinstance(coverage, dict), "invalid capture coverage")
    require(coverage["terminal"] == "complete", "capture did not reach its terminal marker")
    for key in ("dropped", "truncated"):
        require(integer(coverage[key], key) == 0, f"capture reports {key} records")
    records = trace["records"]
    require(isinstance(records, list) and integer(coverage["count"], "count") == len(records), "record count mismatch")

    normalized = []
    role_values = {}
    value_roles = {}
    phase_index = -1
    last_time = -1
    rpc_directions = set()
    for ordinal, record in enumerate(records):
        try:
            require(isinstance(record, dict), "record must be a JSON object")
            require(integer(record["ordinal"], "ordinal") == ordinal, "record ordinal gap or reorder")
            timestamp = integer(record["time_ns"], "time_ns")
            require(timestamp >= last_time, "timestamp moved backwards")
            last_time = timestamp
            phase = PHASES.index(record["phase"])
            require(phase_index <= phase <= phase_index + 1, "copy phase gap or reorder")
            phase_index = phase
            item = normalize_record(record, role_values, value_roles)
            if item["kind"] == "rpc":
                rpc_directions.add(item["direction"])
            normalized.append(item)
        except (TypeError, KeyError, ValueError) as error:
            raise InvalidTrace(f"record {ordinal}: {error}") from error

    require(phase_index == len(PHASES) - 1, "capture is missing copy phases")
    require({"h2g", "g2h"} <= rpc_directions, "capture must contain both RPC directions")
    return {"path": str(path), "sha256": digest(source), "capture": trace, "records": normalized}


def normalize_record(record, role_values, value_roles):
    raw_hex = record["raw_hex"]
    require(isinstance(raw_hex, str) and HEX.fullmatch(raw_hex), "invalid raw_hex")
    data = bytes.fromhex(raw_hex)
    size = integer(record["size"], "size", 1)
    require(len(data) == size, f"record size mismatch: got {len(data)}, declared {size}")
    integer(record["offset"], "offset")
    kind = record["kind"]
    require(isinstance(kind, str) and kind.strip(), "invalid record kind")
    item = {key: value for key, value in record.items() if key not in ("raw_hex", "time_ns", "roles")}
    header_size = 0
    if kind == "rpc":
        require(record["direction"] in ("h2g", "g2h"), "invalid RPC direction")
        header_size = RPC_HEADER.size
        require(header_size <= size <= RPC_MAX_SIZE, "invalid R535 RPC size")
        version, signature, length, function, result, response, _, _ = RPC_HEADER.unpack_from(data)
        require(version == 0x03000000 and signature == 0x43505256, "invalid R535 RPC header")
        require(length == size, "incomplete or overlong R535 RPC")
        item["rpc_header"] = {"function": function, "result": result, "response": response}
        require("rpc_header" not in record, "rpc_header is a derived field")

    roles = record.get("roles", [])
    require(isinstance(roles, list), "invalid roles")
    spans = []
    masked = bytearray(data)
    for field in roles:
        require(isinstance(field, dict), "invalid role field")
        require(set(field) == {"offset", "width", "kind", "domain", "role", "alignment"}, "invalid role field keys")
        offset = integer(field["offset"], "role offset", header_size)
        width = integer(field["width"], "role width")
        end = offset + width
        require(width in (4, 8) and end <= size, "role span is outside captured bytes or has invalid width")
        require(all(end <= start or offset >= stop for start, stop in spans), "overlapping role fields")
        spans.append((offset, end))
        field_kind, domain, role = (field[key] for key in ("kind", "domain", "role"))
        require(field_kind in ("handle", "address"), "only handles and addresses can be normalized")
        require(all(isinstance(label, str) and label.strip() for label in (domain, role)), "role and domain must be named")
        alignment = integer(field["alignment"], "role alignment", 1)
        require(alignment & (alignment - 1) == 0, "role alignment must be a power of two")
        value = int.from_bytes(data[offset:end], "little")
        require(value != 0 and value % alignment == 0, "role field is zero or violates its alignment")
        namespace = field_kind, domain
        role_key = namespace, role
        value_key = namespace, value
        require(role_values.setdefault(role_key, value) == value, f"role {role!r} changed value")
        require(value_roles.setdefault(value_key, role) == role, f"different roles alias {role!r}")
        masked[offset:end] = bytes(width)

    item["roles"] = sorted(roles, key=lambda field: field["offset"])
    item["normalized_hex"] = masked.hex()
    require("normalized_hex" not in record, "normalized_hex is a derived field")
    return item


def differences(linux, sexos):
    left, right = linux["capture"]["identity"], sexos["capture"]["identity"]
    require((left["driver"], right["driver"]) == ("linux", "sexos"), "pass Linux first and SexOS second")
    for key in ("abi", "workload", "firmware_sha256", "vbios_sha256"):
        require(left[key] == right[key], f"incompatible capture identity: {key}")
    left_records, right_records = linux["records"], sexos["records"]
    result = []
    for ordinal, (left_record, right_record) in enumerate(zip(left_records, right_records)):
        changed = {}
        for key in sorted(left_record.keys() | right_record.keys()):
            before, after = left_record.get(key), right_record.get(key)
            if key == "normalized_hex":
                if before != after:
                    old_bytes, new_bytes = bytes.fromhex(before), bytes.fromhex(after)
                    changed[key] = {
                        "byte_offsets": [pos for pos, (old, new) in enumerate(zip(old_bytes, new_bytes)) if old != new],
                        "byte_lengths": [len(old_bytes), len(new_bytes)],
                    }
            elif key not in left_record or key not in right_record or json.dumps(before, sort_keys=True) != json.dumps(after, sort_keys=True):
                changed[key] = {"linux": before, "sexos": after,
                                "present": [key in left_record, key in right_record]}
        if changed:
            result.append({"ordinal": ordinal, "changes": changed})
    if len(left_records) != len(right_records):
        result.append({"ordinal": min(len(left_records), len(right_records)), "record_count": [len(left_records), len(right_records)]})
    return result


def inspect_ventoy_v4(path):
    source = path.read_bytes()
    messages = []
    current = None
    for line in source.decode().splitlines():
        header = V4_HEADER.search(line)
        if header:
            function = int(header[1])
            current = None
            if function in (4098, 4097):
                message_size, payload_size, result, response = (int(value, 16) for value in header.groups()[1:])
                current = {"function": function, "message_size": message_size,
                           "payload_size": payload_size, "result": result, "response": response,
                           "header_line": line, "payload": bytearray()}
                messages.append(current)
            continue
        row = V4_ROW.search(line)
        if row and current is not None:
            payload = current["payload"]
            row_hex = re.split(r"\s{2,}", row[2], maxsplit=1)[0]
            require(re.fullmatch(r"[0-9a-f]{2}(?: [0-9a-f]{2}){0,15}", row_hex), "invalid Ventoy v4 row")
            require(int(row[1], 16) == len(payload), "Ventoy v4 payload offset gap or reorder")
            payload.extend(bytes.fromhex(row_hex))
            require(len(payload) <= current["payload_size"], "Ventoy v4 payload exceeds declared size")

    require([message["function"] for message in messages] == [4098, 4097], "expected one Ventoy v4 4098 followed by 4097")
    for message, expected in zip(messages, (6224, 0)):
        payload = message.pop("payload")
        require(len(payload) == message["payload_size"] == expected, "incomplete or unexpected Ventoy v4 payload")
        require(message["message_size"] == RPC_HEADER.size + expected, "invalid Ventoy v4 message size")
        message["payload_sha256"] = digest(payload)
        message["payload_hex"] = payload.hex()
    return {"scope": "startup-only", "path": str(path), "sha256": digest(source), "messages": messages}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    compare = commands.add_parser("compare", help="compare complete Linux and SexOS copy captures")
    compare.add_argument("linux", type=Path)
    compare.add_argument("sexos", type=Path)
    startup = commands.add_parser("inspect-ventoy-v4", help="inspect the legacy startup-only dmesg export")
    startup.add_argument("log", type=Path)
    args = parser.parse_args(argv)
    try:
        if args.command == "inspect-ventoy-v4":
            report = inspect_ventoy_v4(args.log)
            status = 0
        else:
            linux, sexos = read_copy(args.linux), read_copy(args.sexos)
            changes = differences(linux, sexos)
            report = {"scope": "copy", "linux": linux, "sexos": sexos,
                      "first_divergence": changes[0] if changes else None, "differences": changes}
            status = int(bool(changes))
    except (KeyError, OSError, TypeError, ValueError) as error:
        print(f"invalid capture: {error}", file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2, sort_keys=True))
    return status


if __name__ == "__main__":
    sys.exit(main())
