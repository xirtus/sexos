#!/usr/bin/env python3
"""Add narrowly filtered, always-on GR/VAS capture to the patched v6 GSP source.

Run on Void's *copy* of the pinned 6.13.8 Artix tree after v5 and v6 patches.
The golden GR context is promoted during Nouveau initialization, before the
v7r3 worker can arm its general RPC window. This filter records only function
76/control 0x2080012b (GR promotion) and 0x90f10106 (VAS reserved PDE roots)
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
RPC_STRUCT = '''struct nvfw_gsp_rpc {
	u32 header_version;
	u32 signature;
	u32 length;
	u32 function;
	u32 rpc_result;
	u32 rpc_result_private;
	u32 sequence;
	union {
		u32 spare;
		u32 cpuRmGfid;
	};
	u8  data[];
};
'''
RPC_HELPER = '''
/* R535 GSP_RM_CONTROL=76; payload command at offset 8 of its 24-byte header.
 * Keep the v5/v6 8 KiB per-record and 64 KiB total bounds. This check adds no
 * MMIO reads and does not change the control's timing or return value.
 */
static bool
r535_boot_promote_rpc(const struct nvfw_gsp_rpc *rpc, u32 size)
{
\tconst u8 *payload = (const u8 *)rpc + sizeof(*rpc);
\t__le32 command;

\tif (rpc->function != 76 || size < sizeof(*rpc) + 12)
\t\treturn false;
\tmemcpy(&command, payload + 8, sizeof(command));
\treturn le32_to_cpu(command) == 0x2080012b ||
\t       le32_to_cpu(command) == 0x90f10106;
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
    for old, new in ((OLD_FILTER, OLD_FILTER), (RPC_STRUCT, RPC_STRUCT + RPC_HELPER),
                     (OLD_RECV, NEW_RECV),
                     (OLD_SEND, NEW_SEND)):
        if source.count(old) != 1:
            raise ValueError(f"expected one pinned v6 anchor, found {source.count(old)}: {old[:50]!r}")
        source = source.replace(old, new, 1)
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
