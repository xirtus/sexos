#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
"""Regenerate the host-only GA104 graphics MME fixture from Mesa 25.0.3."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
FIXTURE = HERE / "graphics_mme.json"
SOURCES = {
    "nvk_mme.h": "519abdd01842bab84816e93f78bfedb29780ee2138e8414452d449fb449cc3b5",
    "nvk_cmd_clear.c": "a00be3a6b1911bb6ff71a7aa6954126f1ffc5026140d5d03960717b9d38d69b6",
    "nvk_cmd_draw.c": "a1c57649b21d4ef89b1c5cfb7efcd15f710c3ef74371d4fedd629be8cad0e94f",
    "nvk_cmd_buffer.h": "4c098b6bf5ee9ab5eb89c3067b83867f5f80b76ae99faf0b3acd7e61c35b5999",
}
MME_SOURCES = (
    "mme_sim.c", "mme_fermi.c", "mme_fermi_builder.c", "mme_fermi_sim.c",
    "mme_tu104.c", "mme_tu104_builder.c", "mme_tu104_sim.c",
)


def between(source, start, end):
    begin = source.index(start)
    return source[begin:source.index(end, begin)]


def generate(mesa, build):
    nouveau = mesa / "src/nouveau"
    source = {}
    for name, digest in SOURCES.items():
        raw = (nouveau / "vulkan" / name).read_bytes()
        if sha256(raw).hexdigest() != digest:
            raise ValueError(f"{name} differs from the pinned Mesa 25.0.3 source")
        source[name] = raw.decode()

    # Extract unmodified builder definitions and helpers. The harness only
    # supplies the fixed root-field prefix and known inputs for this case.
    extract = between(source["nvk_mme.h"], "enum nvk_mme {",
                      "typedef void (*nvk_mme_builder_func)")
    extract += between(source["nvk_cmd_clear.c"], "void\nnvk_mme_clear",
                       "const struct nvk_mme_test_case")
    extract += between(source["nvk_cmd_draw.c"], "static void\nnvk_mme_set_cb0_mthd",
                       "VKAPI_ATTR void VKAPI_CALL\nnvk_CmdDraw")
    (build / "nvk_mme_extract.h").write_text(extract)

    headers = nouveau / "headers"
    classes = headers / "nvidia/classes"
    generated = []
    for cls in ("cl902d", "cl9097", "clc597"):
        name = f"nv_push_{cls}"
        c_file = build / f"{name}.c"
        subprocess.run([
            sys.executable, headers / "class_parser.py",
            "--in-h", classes / f"{cls}.h", "--out-h", build / f"{name}.h",
            "--out-c", c_file,
        ], check=True)
        generated.append(c_file)

    includes = (mesa / "include", mesa / "src", nouveau / "mme", headers,
                classes, nouveau / "winsys", build)
    binary = build / "graphics_mme"
    subprocess.run([
        "cc", "-std=gnu11", *(f"-I{path}" for path in includes),
        "-DHAVE___BUILTIN_CLZ", "-DHAVE___BUILTIN_CLZLL",
        "-DHAVE___BUILTIN_FFS", "-DHAVE___BUILTIN_FFSLL",
        HERE / "graphics_mme_harness.c",
        *(nouveau / "mme" / name for name in MME_SOURCES),
        *generated, "-o", binary,
    ], check=True)
    output = subprocess.check_output([binary], text=True, timeout=10)

    macros = {}
    for line in output.splitlines():
        tag, *values = line.split()
        if tag == "macro":
            (macro,) = values
            macros[macro] = {"arguments": [], "words": [], "effective_methods": []}
        elif tag == "argument":
            (argument,) = values
            macros[macro]["arguments"].append(argument)
        elif tag == "word":
            (word,) = values
            macros[macro]["words"].append(word)
        elif tag == "method":
            macros[macro]["effective_methods"].append(values)
        else:
            raise ValueError(f"unexpected MME simulator output {line!r}")

    return {"mesa": "25.0.3", "class": "c797", "mme_isa": "tu104", "macros": macros}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mesa", type=Path, help="unmodified Mesa 25.0.3 release tree")
    parser.add_argument("--check", action="store_true", help="compare with tracked fixture")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="ga104-graphics-mme-") as temporary:
        result = generate(args.mesa.resolve(), Path(temporary))
    output = json.dumps(result, indent=2) + "\n"
    if args.check:
        if FIXTURE.read_text() != output:
            parser.error("generated and tracked MME fixtures differ")
    else:
        sys.stdout.write(output)


if __name__ == "__main__":
    main()
