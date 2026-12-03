#!/usr/bin/env python3
"""Add narrowly filtered, always-on GR/VAS capture to the patched v6 GSP source.

Run on Void's *copy* of the pinned 6.13.8 Artix tree after v5 and v6 patches.
The golden GR context is promoted during Nouveau initialization, before the
v7r3 worker can arm its general RPC window. This filter records function
76/control 0x2080012b (GR promotion) and 0x90f10106 (VAS reserved PDE roots),
function 10 frees and class-filtered function 103 allocations,
while disarmed; the existing armed behavior is unchanged.
"""
import argparse
from pathlib import Path

MARKER = "r535_boot_promote_rpc(const struct nvfw_gsp_rpc *rpc, u32 size)"
OLD_FILTER = '''static bool
r535_boot_rpc(u32 fn)
{
\treturn READ_ONCE(r535_copy_armed) || fn == 72 || fn == 73 ||
\t       fn == 4098 || fn == 4097;
}
'''
NEW_FILTER = OLD_FILTER
RPC_STRUCT_ANCHOR = "\t\tu32 cpuRmGfid;\n\t};\n\tu8  data[];\n};\n"
PROMOTE_HELPER = '''
/* R535 FREE=10, GSP_RM_CONTROL=76 and GSP_RM_ALLOC=103. Capture the golden
 * promotion, VAS root and lifecycle of their RM object tree.
 * Keep the v5/v6 8 KiB per-record and 64 KiB total bounds. This check adds no
 * MMIO reads and leaves the RPC contents and return value intact.
 */
static bool
r535_boot_promote_rpc(const struct nvfw_gsp_rpc *rpc, u32 size)
{
\tconst u8 *payload = (const u8 *)rpc + sizeof(*rpc);
\t__le32 field;

\t/* FREE has no class field. Keep all request/reply records. */
\tif (rpc->function == 10)
\t\treturn true;
\tif (rpc->function == 103) {
\t\tif (size < sizeof(*rpc) + 16)
\t\t\treturn false;
\t\tmemcpy(&field, payload + 12, sizeof(field));
\t\tswitch (le32_to_cpu(field)) {
\t\tcase 0x0000: /* NV01_ROOT */
\t\tcase 0x0080: /* NV01_DEVICE_0 */
\t\tcase 0x2080: /* NV20_SUBDEVICE_0 */
\t\tcase 0x90f1: /* FERMI_VASPACE_A */
\t\tcase 0xc56f: /* AMPERE_CHANNEL_GPFIFO_A */
\t\t\treturn true;
\t\tdefault:
\t\t\treturn false;
\t\t}
\t}
\tif (rpc->function != 76 || size < sizeof(*rpc) + 12)
\t\treturn false;
\tmemcpy(&field, payload + 8, sizeof(field));
\treturn le32_to_cpu(field) == 0x2080012b ||
\t       le32_to_cpu(field) == 0x90f10106;
}
'''
OLD_RECV = '''captured = received >= sizeof(*msg) && r535_boot_rpc(msg->function) &&
\t\t   r535_boot_enabled(gsp);'''
NEW_RECV = '''captured = received >= sizeof(*msg) &&
\t\t   (r535_boot_rpc(msg->function) ||
\t\t    r535_boot_promote_rpc(msg, received)) &&
\t\t   r535_boot_enabled(gsp);'''
OLD_SEND = '''if (r535_boot_rpc(fn) && r535_boot_enabled(gsp)) {'''
NEW_SEND = '''if ((r535_boot_rpc(fn) || r535_boot_promote_rpc(rpc, rpc->length)) &&
\t    r535_boot_enabled(gsp)) {'''


def apply(source: str) -> str:
    if MARKER in source:
        raise ValueError("promotion filter already present")
    for old, new in ((OLD_FILTER, NEW_FILTER), (OLD_RECV, NEW_RECV),
                     (OLD_SEND, NEW_SEND)):
        if source.count(old) != 1:
            raise ValueError(f"expected one pinned v6 anchor, found {source.count(old)}: {old[:50]!r}")
        source = source.replace(old, new, 1)
    anchor = RPC_STRUCT_ANCHOR
    if source.count(anchor) != 1:
        raise ValueError(f"expected one complete RPC struct anchor, found {source.count(anchor)}")
    source = source.replace(anchor, anchor + PROMOTE_HELPER, 1)
    return source


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("r535_c", type=Path, help="Void copy of nvkm/subdev/gsp/r535.c after v5+v6")
    parser.add_argument("--check", action="store_true", help="validate anchors without writing")
    args = parser.parse_args()
    original = args.r535_c.read_text()
    updated = apply(original)
    if not args.check:
        args.r535_c.write_text(updated)


if __name__ == "__main__":
    main()
