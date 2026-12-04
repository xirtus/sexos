#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Verify the joined NVK blue-clear and red-triangle phase pair offline."""

import argparse
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
import struct

from decode_commands import decode_push
from nvk_producer import decode as producer
from verify_compute_capture import bounded_read, capture_bytes, read_phase, verify_backing


C797, C7B5 = 0xc797, 0xc7b5
SUBC_3D, SUBC_COPY = 0, 4
CLEAR, DRAW = 2, 10  # Mesa 25.0.3 nvk_mme.h
OTHER_DRAW_MACROS = {*range(11, 16), 20}
DIRECT_DRAW_METHODS = {*range(0x268, 0x278, 4), 0xd74, 0xd78, 0x1214, 0x1218,
                       0x1614, 0x1618, *range(0x17e4, 0x17fc, 4), 0x19d0}
WIDTH = HEIGHT = 4
PIXEL_BYTES, PAGE_BYTES = 64, 4096
RGBA8 = 0xd5
GOB_WIDTH_BYTES, GOB_HEIGHT = 64, 8
TARGET_BYTES = GOB_WIDTH_BYTES * GOB_HEIGHT
READBACK_WITNESS = struct.Struct("<8s3Q")
PRODUCER = Path(__file__).resolve().parent / "nvk_producer"
WORKLOAD = PRODUCER / "workloads"
MME_REFERENCE = json.loads((PRODUCER / "graphics_mme.json").read_text())["macros"]


def phase_output(directory, draw, copy):
    names = {"initial.bin": PAGE_BYTES, "readback.bin": PAGE_BYTES, "pixels.bin": PIXEL_BYTES,
             "readback-witness.bin": READBACK_WITNESS.size + PAGE_BYTES}
    raw = {name: bounded_read(directory / name, limit) for name, limit in names.items()}
    hashes = {name: sha256(data).hexdigest() for name, data in raw.items()}
    digest_file = "".join(f"{digest}  {name}\n" for name, digest in hashes.items()).encode()
    if bounded_read(directory / "workload.sha256", 512) != digest_file:
        raise ValueError("workload readback hashes differ from the phase manifest")
    if bounded_read(directory / "workload.exit", 16) != b"0\n":
        raise ValueError("graphics workload did not exit successfully")
    initial = bytes((0xa7 ^ (i * 73)) & 0xff for i in range(PAGE_BYTES))
    color = bytes.fromhex("ff0000ff" if draw else "0000ffff")
    pixels = color * (WIDTH * HEIGHT)
    if raw["initial.bin"] != initial or raw["readback.bin"] != pixels + initial[PIXEL_BYTES:] or raw["pixels.bin"] != pixels:
        raise ValueError("graphics readback differs from the expected pixels or host buffer guards")
    witness = raw["readback-witness.bin"]
    if len(witness) != READBACK_WITNESS.size + PAGE_BYTES:
        raise ValueError("graphics readback witness has the wrong length")
    magic, va, offset, size = READBACK_WITNESS.unpack_from(witness)
    if magic != b"NVKRDB1\0" or va == 0 or offset != 0 or size != PAGE_BYTES:
        raise ValueError("invalid graphics readback address witness")
    if witness[READBACK_WITNESS.size:] != raw["readback.bin"]:
        raise ValueError("address witness bytes differ from the exported CPU readback")
    gem = copy["destination_gem"]
    if va != copy["destination_va"] or gem["offset"] != offset:
        raise ValueError("copy destination differs from the workload readback VA or GEM offset")
    for stage in ("vertex", "fragment"):
        original = (WORKLOAD / f"offscreen_triangle.{stage[:4]}.spv").read_bytes()
        used = bounded_read(directory / f"{stage}_used.spv", len(original))
        if used != original:
            raise ValueError(f"graphics {stage} SPIR-V differs from the workload asset")
        hashes[f"{stage}_used.spv"] = sha256(used).hexdigest()
    binding = {
        "device_va": va, "bytes": size, "gem": gem,
        "witness_sha256": hashes["readback-witness.bin"],
        "source": "Vulkan workload address and sole producer-time synchronous VM_BIND",
    }
    return hashes, binding


def verify_raw_target(records, target, clear_push, last_exec_result, draw):
    """Correlate one CPU read of the same tiled BO before and after the fence."""
    va, gem = target["va"], target["gem"]
    owner = [(row, raw) for row, raw in records
             if row["kind"] == "target_owner" and row["va"] == va]
    snapshots = [(row, bytes(raw)) for row, raw in records
                 if row["kind"] == "target_raw" and row["va"] == va]
    unavailable = [row for row, _ in records
                   if row["kind"] == "target_raw_unavailable" and row["va"] == va]
    if len(owner) != 1 or len(snapshots) != 2 or unavailable:
        raise ValueError("raw C797 target BO is unavailable or ambiguous")
    binding = owner[0][0]
    if (binding["bo"] != gem["handle"] or binding["offset"] != gem["offset"]
            or binding["offset"] + PAGE_BYTES > binding["allocation_bytes"]
            or binding["seq"] >= clear_push or binding["flags"] & 1 == 0):
        raise ValueError("raw target owner differs from the C797 VM_BIND")
    ordered = sorted(snapshots, key=lambda item: item[0]["phase"])
    before, after = ordered
    if ([row["phase"] for row, _ in ordered] != [0, 1]
            or before[0]["seq"] <= binding["seq"]
            or before[0]["seq"] >= clear_push
            or after[0]["seq"] <= last_exec_result):
        raise ValueError("raw target snapshots do not bracket the graphics work")
    if any(row[field] != binding[field] for row, _ in ordered
           for field in ("va", "bo", "offset", "allocation_bytes")):
        raise ValueError("raw target page differs from the bound BO")
    if before[1][TARGET_BYTES:] != after[1][TARGET_BYTES:]:
        raise ValueError("C797 wrote beyond the owned 64x8 tiled GOB")
    expected = bytes.fromhex("ff0000ff" if draw else "0000ffff")
    rows = (0, 0x10, 0x40, 0x50)
    if any(after[1][start:start + 16] != expected * WIDTH for start in rows):
        raise ValueError("raw tiled C797 pixels differ from the oracle color")
    return {"va": va, "gem": gem, "pre_record": before[0]["seq"],
            "post_record": after[0]["seq"],
            "pre_sha256": sha256(before[1]).hexdigest(),
            "post_sha256": sha256(after[1]).hexdigest(),
            "tail_unchanged_bytes": PAGE_BYTES - TARGET_BYTES}


def check_settings(regs, expected, message):
    if any(regs.get(method) != value for method, value in expected.items()):
        raise ValueError(message)


def verify_target(regs, targets, mappings):
    va = address(regs, 0x0800, 0xff)
    target = targets.get(va)
    if target is None or (target["slot"], target["format"], target["width"],
                          target["height"], target["layers"]) != (0, RGBA8, WIDTH, HEIGHT, 1):
        raise ValueError("C797 color target does not match the captured 4x4 RGBA8 attachment")
    flags, pitch = target["layout_flags"], target["pitch"]
    # Mesa NIL clamps this one-mip 4x4 RGBA8 2D image to one Fermi8 GOB.
    # The level extent is padded to 64 bytes by 8 rows before sizing.
    if flags & ~4 or pitch != GOB_WIDTH_BYTES or va % TARGET_BYTES:
        raise ValueError("expected the optimal-tiled NVK target without a linear shadow")
    check_settings(regs, {0x0808: pitch // 4, 0x080c: HEIGHT, 0x0810: RGBA8,
                          0x0814: 0, 0x0818: 1, 0x081c: TARGET_BYTES // 4,
                          0x0820: 0, 0x19e0: bool(flags & 4),
                          0x0ff4: WIDTH << 16, 0x0ff8: HEIGHT << 16},
                   "C797 target methods differ from the producer attachment")
    if mappings.resolve(va, TARGET_BYTES) != target["gem"]:
        raise ValueError("captured C797 target GEM binding changed")
    return dict(target, minimum_tiled_backing_bytes=TARGET_BYTES)


def address(regs, high_method, high_mask):
    high, low = regs.get(high_method), regs.get(high_method + 4)
    if high is None or low is None or high & ~high_mask:
        raise ValueError("missing or truncated GPU address in push methods")
    return (high << 32) | low


def verify_shaders(regs, resources, mappings, records):
    output = {}
    for label, kind, stage in (("vertex", 1, 0), ("fragment", 5, 4)):
        base = 0x2000 + kind * 64
        entry = address(regs, base + 0x14, 0xff)
        header = resources.get(("header", entry))
        program = resources.get(("program", entry + 128))
        if (regs.get(base) != 1 | kind << 4 or not header or not program
                or len(header[1]) != 128 or not entry or entry % 128
                or header[0]["stage"] != stage or program[0]["stage"] != stage
                or program[0]["entry_va"] != entry or program[0]["sm"] != 86
                or regs.get(base + 0x0c) != program[0]["gprs"]):
            raise ValueError(f"C797 {label} pipeline lacks matching GA104 header and program")
        for row, raw in (header, program):
            if mappings.resolve(row["va"], len(raw)) != row["gem"]:
                raise ValueError(f"C797 {label} shader GEM binding changed")
        if (header[0]["gem"]["handle"] != program[0]["gem"]["handle"]
                or header[0]["gem"]["offset"] + 128 != program[0]["gem"]["offset"]):
            raise ValueError(f"C797 {label} header and program GEM ranges are not adjacent")
        output[label] = {"header": capture_bytes(*header), "program": capture_bytes(*program)}
    selected = (capture for shader in output.values() for capture in shader.values())
    verify_backing(records, selected, "C797 shader")
    return output


def uploaded_macro(macro, uploads, packets, ram, metadata):
    start, location = uploads.get(macro, (None, None))
    recorded = metadata.get((macro, start))
    packet = packets.get(start)
    if recorded is None or packet is None:
        raise ValueError("C797 macro invocation lacks its recorded upload")
    row, data = recorded
    instruction_ref, instruction_words = packet
    words = struct.unpack(f"<{len(data) // 4}I", data)
    if row["seq"] >= instruction_ref["producer_push"] or words != instruction_words:
        raise ValueError("C797 MME upload packet length, words or producer order differ")
    if start + len(words) > 8192 or any(ram.get(start + i) != word for i, word in enumerate(words)):
        raise ValueError("C797 uploaded MME words differ from producer macro bytes")
    reference = MME_REFERENCE[str(macro)]
    if words != tuple(int(word, 16) for word in reference["words"]):
        raise ValueError("C797 MME words differ from the pinned Mesa 25.0.3 builder")
    return {"id": macro, "instruction_ram_dword": start, "start_table_ref": location,
            "instruction_ref": instruction_ref, "record": row["seq"],
            "sha256": sha256(data).hexdigest()}


def validate_readback_mapping(records, copy, exec_batch):
    dest = copy["destination_va"]
    output = copy["destination_gem"]
    batches, results, overlapping = {}, {}, []
    exec_result = None
    last_exec = 0
    for row, _ in records:
        kind = row["kind"]
        if kind == "bind":
            batches[row["seq"]] = row
        elif kind == "bind_result":
            results[row["batch"]] = row["seq"]
        elif kind == "bind_op" and row["va"] < dest + PAGE_BYTES and dest < row["va"] + row["bytes"]:
            overlapping.append(row)
        elif kind == "exec" and row["channel"] == copy["channel"]:
            last_exec = row["seq"]
        elif kind == "exec_result" and row["batch"] == exec_batch:
            exec_result = row["seq"]

    initial, *later = overlapping
    batch = batches[initial["batch"]]
    if (initial["seq"] != output["bind_op_seq"] or initial["flags"]
            or batch["flags"] or batch["waits"] or batch["signals"]
            or results[initial["batch"]] >= copy["producer_push"]):
        raise ValueError("readback VA lacks a sole unchanged synchronous producer VM_BIND")
    for op in later:
        batch = batches[op["batch"]]
        if (len(later) != 1 or exec_result is None
                or last_exec != exec_batch or batch["seq"] <= exec_result
                or op["op"] != 1 or op["bo"] or op["bo_offset"] or op["flags"]
                or batch["flags"] or batch["waits"] or batch["signals"]
                or (op["va"], op["bytes"]) != (initial["va"], initial["bytes"])):
            raise ValueError("readback VA lacks a sole unchanged synchronous producer VM_BIND")


def verify_commands(records, joins, draw):
    joined = {row["producer_exec"]: row for row in joins}
    maps = producer.Mappings()
    requests = defaultdict(list)
    targets, macros, resources = {}, {}, {}
    classes = {}
    registers = defaultdict(dict)
    starts = defaultdict(dict)
    instructions = defaultdict(dict)
    instruction_packets = defaultdict(dict)
    start_slot, instruction_cursor = {}, {}
    clears, draws, copies = [], [], []
    wait = {}

    for row, raw in records:
        kind = row["kind"]
        if kind == "bind_op":
            requests[row["batch"]].append(row)
        elif kind == "bind_result":
            for op in requests.pop(row["batch"], []):
                maps.change(op)
        elif kind == "target":
            targets[row["va"]] = row
        elif kind == "mme" and row["class"] == C797:
            if len(raw) > 8192 * 4 or row["instruction_ram_dword"] >= 8192:
                raise ValueError("C797 captured MME range exceeds oracle bound")
            macros[row["macro"], row["instruction_ram_dword"]] = row, raw
        elif kind in ("header", "program"):
            resources[kind, row["va"]] = row, raw
        elif kind == "push":
            batch = joined[row["batch"]]
            channel = batch["channel"]
            decoded = decode_push(raw)
            if not decoded["complete"]:
                raise ValueError("undecoded graphics oracle push bytes")
            for packet in decoded["packets"]:
                if packet["mode"] == "NOP":
                    continue
                subc, method, args = packet["subchannel"], packet["method"], packet["arguments"]
                location = {"channel": channel, "producer_push": row["seq"],
                            "byte_offset": packet["offset"], "kernel_exec": batch["kernel_exec"],
                            "ring_record": batch["ring_records"][row["index"]]}
                key = channel, subc
                regs = registers[key]
                if method == 0 and subc in (SUBC_3D, SUBC_COPY):
                    if packet["mode"] != "INC" or len(args) != 1:
                        raise ValueError("graphics or copy SET_OBJECT lacks the single INC form")
                    if key in classes and classes[key] != args[0]:
                        regs.clear()
                        starts[key].clear()
                        instructions[key].clear()
                        instruction_packets[key].clear()
                        start_slot.pop(key, None)
                        instruction_cursor.pop(key, None)
                    classes[key] = args[0]
                if (subc == SUBC_3D and method in (0x3810, 0x3850)
                        and classes.get(key) != C797):
                    raise ValueError("graphics oracle macro lacks the C797 class binding")
                if subc == SUBC_3D and classes.get(key) == C797:
                    if method == 0x0114 and packet["mode"] == "ONE_INC" and len(args) > 1:
                        instruction_packets[key][args[0]] = location, tuple(args[1:])
                    if 0x3800 <= method < 0x4000 and (method - 0x3800) % 8 == 0:
                        macro = (method - 0x3800) // 8
                        if macro in OTHER_DRAW_MACROS:
                            raise ValueError("unexpected draw macro in the bounded C797 phase")
                        if macro in (CLEAR, DRAW):
                            reference = MME_REFERENCE[str(macro)]
                            require_args = [int(word, 16) for word in reference["arguments"]]
                            if packet["mode"] != "ONE_INC" or args != require_args:
                                raise ValueError("C797 clear or draw macro arguments differ")
                            target = verify_target(regs, targets, maps)
                            operation = dict(location, target=target, target_memory=regs[0x0814], mme=uploaded_macro(
                                macro, starts[key], instruction_packets[key], instructions[key], macros))
                            if macro == CLEAR:
                                if clears:
                                    raise ValueError("repeated C797 clear invocation")
                                check_settings(regs, {0x341c: 0, 0x10f8: 0x10, 0xd6c: WIDTH << 16,
                                                      0xd70: HEIGHT << 16, 0xd80: 0, 0xd84: 0,
                                                      0xd88: 0x3f800000, 0xd8c: 0x3f800000},
                                               "C797 clear is not the blue full-target clear")
                                clears.append(operation)
                            else:
                                if not draw or draws or not clears or clears[0]["target"] != target or clears[0]["channel"] != channel:
                                    raise ValueError("C797 draw lacks the single preceding clear on its target")
                                check_settings(regs, {0x340c: 4, 0x341c: 0},
                                               "C797 draw is not an ordinary triangle")
                                operation["shaders"] = verify_shaders(regs, resources, maps, records)
                                draws.append(operation)
                            wait.pop(channel, None)
                    elif method == 0x0110 and args == [0] and (draws or clears):
                        wait[channel] = location
                for i, arg in enumerate(args):
                    delta = i if packet["mode"] == "INC" else int(packet["mode"] == "ONE_INC" and i > 0)
                    at = method + delta * 4
                    if subc == SUBC_3D and classes.get(key) == C797:
                        if at in DIRECT_DRAW_METHODS:
                            raise ValueError("unexpected direct C797 draw/clear instead of NVK macro")
                        if at in (0x3810, 0x3814, 0x3850, 0x3854) and method not in (0x3810, 0x3850):
                            raise ValueError("C797 oracle macro has split or ambiguous framing")
                        if at == 0x011c:
                            start_slot[key] = arg
                        elif at == 0x0120:
                            if key not in start_slot or arg >= 8192:
                                raise ValueError("C797 MME start write lacks a bounded macro pointer")
                            starts[key][start_slot.pop(key)] = arg, location
                        elif at == 0x0114:
                            instruction_cursor[key] = arg
                        elif at == 0x0118:
                            position = instruction_cursor.get(key, 8192)
                            if position >= 8192:
                                raise ValueError("C797 MME push exceeds instruction RAM bound")
                            instructions[key][position] = arg
                            instruction_cursor[key] = position + 1
                    if subc == SUBC_COPY and at == 0x0300 and (
                        method != at or packet["mode"] != "IMMEDIATE" or len(args) != 1
                    ):
                        raise ValueError("copy launch lacks the single immediate NVK form")
                    regs[at] = arg
                if subc == SUBC_COPY and method == 0x0300 and clears:
                    target = clears[0]["target"]
                    source = address(regs, 0x0400, 0x1ffff)
                    if source == target["va"]:
                        copy_class = classes.get(key)
                        if copy_class is not None and copy_class != C7B5:
                            raise ValueError("graphics copy candidate has a conflicting copy class bind")
                        if (channel != clears[0]["channel"] or channel not in wait
                                or bool(draws) != draw or copies or args != [0x306]):
                            raise ValueError("C797 framebuffer copy lacks ordered wait, layout or unique launch")
                        tiled_memory = (draws[-1] if draws else clears[-1])["target_memory"]
                        check_settings(regs, {0x0410: target["pitch"], 0x0414: 16, 0x0418: 16,
                                              0x041c: HEIGHT, 0x0728: tiled_memory | 0x1000,
                                              0x072c: target["pitch"], 0x0730: HEIGHT, 0x0734: 1,
                                              0x0738: 0, 0x0744: 0, 0x0748: 0},
                                       "graphics copy rectangle or pitch differs from the readback")
                        if maps.resolve(source, TARGET_BYTES) != target["gem"]:
                            raise ValueError("graphics copy source binding changed")
                        dest = address(regs, 0x0408, 0x1ffff)
                        output = maps.resolve(dest, PAGE_BYTES)
                        if output["handle"] == target["gem"]["handle"]:
                            raise ValueError("graphics copy destination aliases the target GEM")
                        copy = dict(location, source_va=source, destination_va=dest,
                                    destination_gem=output, preceding_wait=wait[channel],
                                    observed_copy_class=copy_class)
                        validate_readback_mapping(records, copy, row["batch"])
                        copies.append(copy)
    if len(clears) != 1 or len(copies) != 1 or len(draws) != int(draw):
        raise ValueError("graphics phase lacks the expected clear, draw count or copy")
    return {"clear": clears[0], "draw": draws[0] if draw else None, "copy_candidate": copies[0]}


def verify_pair(control, draw):
    result = {}
    for name, phase in (("control", control), ("draw", draw)):
        records, joins, hashes = read_phase(phase)
        commands = verify_commands(records, joins, name == "draw")
        exec_results = [row["seq"] for row, _ in records
                        if row["kind"] == "exec_result"]
        if not exec_results:
            raise ValueError("graphics phase lacks a completed EXEC ioctl")
        target_raw = verify_raw_target(records, commands["clear"]["target"],
                                       commands["clear"]["producer_push"],
                                       max(exec_results), name == "draw")
        output_hashes, binding = phase_output(phase, name == "draw", commands["copy_candidate"])
        result[name] = dict(commands, input_sha256=hashes, workload_output_sha256=output_hashes,
                            host_readback_binding=binding, raw_target=target_raw)
    for stream in ("producer", "exec", "ring"):
        if result["control"]["input_sha256"][stream] == result["draw"]["input_sha256"][stream]:
            raise ValueError(f"graphics control and draw phases reuse the same {stream} snapshot")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("draw", type=Path)
    args = parser.parse_args()
    try:
        result = verify_pair(args.control, args.draw)
    except (KeyError, OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
