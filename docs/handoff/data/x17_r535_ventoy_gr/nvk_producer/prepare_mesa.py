#!/usr/bin/env python3
"""Install the producer hooks into a disposable, pinned Mesa 25.0.3 tree."""

import argparse
import hashlib
import json
from pathlib import Path


HERE = Path(__file__).resolve().parent
NVK = Path("src/nouveau/vulkan")

INCLUDE = '#include "nvk_oracle_capture.h"\n'
BACKEND_INCLUDE = '#include "../../nvk_oracle_capture.h"\n'

EXEC_HEAD = """   const uint64_t capture = NVK_ORACLE(EXEC, NULL, 0, ctx->ws_dev->fd,
      ctx->req.channel, ctx->req.push_count, ctx->req.wait_count, ctx->req.sig_count);
   if (capture) {
      for (unsigned i = 0; i < ctx->req.push_count; i++) {
         const struct drm_nouveau_exec_push *push = &ctx->req_push[i];
         const void *map = ctx->oracle_push_map[i];
         NVK_ORACLE(PUSH, map, map ? push->va_len : 0, capture, i, push->va,
                    push->va_len, push->flags);
      }
   }
"""
EXEC_REPLY = """   if (capture)
      NVK_ORACLE(EXEC_RESULT, NULL, 0, capture, (uint64_t)(int64_t)err);
"""

BIND_HEAD = """   const uint64_t capture = NVK_ORACLE(BIND, NULL, 0, {fd}, {count},
      {wait}, {signal}, {flags});
"""
BIND_OP = """      NVK_ORACLE(BIND_OP, NULL, 0, capture, {index}, op->op, op->flags,
                 op->handle, op->addr, op->range, op->bo_offset);
"""
BIND_REPLY = """   if (capture)
      NVK_ORACLE(BIND_RESULT, NULL, 0, capture, (uint64_t)(int64_t)err);
"""


def insert_before(anchor, block):
    return anchor, block + anchor


def insert_after(anchor, block):
    return anchor, anchor + block


def prepend_include(anchor, directive=INCLUDE):
    return insert_before(anchor, directive)


EXEC_IOCTL = """   int err = drmCommandWriteRead(ctx->ws_dev->fd, DRM_NOUVEAU_EXEC,
                                 &ctx->req, sizeof(ctx->req));
"""
EMPTY_EXEC_IOCTL = """   err = drmCommandWriteRead(ctx->ws_dev->fd, DRM_NOUVEAU_EXEC,
                             &empty, sizeof(empty));
"""
QUEUED_BIND_IOCTL = """   int err = drmCommandWriteRead(ctx->ws_dev->fd, DRM_NOUVEAU_VM_BIND,
                                 &ctx->req, sizeof(ctx->req));
"""
DIRECT_BIND_IOCTL = """   int err = drmCommandWriteRead(dev->ws_dev->fd, DRM_NOUVEAU_VM_BIND,
                                 &vmbind, sizeof(vmbind));
"""
DIRECT_BIND_HEAD = BIND_HEAD.format(fd="dev->ws_dev->fd", count=1, wait=0, signal=0, flags="vmbind.flags")
QUEUED_BIND_HEAD = BIND_HEAD.format(
    fd="ctx->ws_dev->fd", count="ctx->req.op_count",
    wait="ctx->req.wait_count", signal="ctx->req.sig_count", flags="ctx->req.flags",
)

EDITS = {
    "meson.build": [
        insert_after("  'nvk_queue.h',\n",
                     "  'nvk_oracle_capture.c',\n  'nvk_oracle_target.c',\n"),
    ],
    "nvkmd/nvkmd.h": [
        insert_after("struct nvkmd_ctx_exec {\n", "   const void *oracle_map;\n"),
    ],
    "nvkmd/nouveau/nvkmd_nouveau.h": [
        insert_before("   struct drm_nouveau_exec req;\n",
                      "   const void *oracle_push_map[NVKMD_NOUVEAU_MAX_PUSH];\n"),
    ],
    "nvkmd/nouveau/nvkmd_nouveau_ctx.c": [
        prepend_include('#include "nvkmd_nouveau.h"\n', BACKEND_INCLUDE),
        insert_before("""   *ctx_out = &ctx->base;

   return VK_SUCCESS;
}

static void
nvkmd_nouveau_exec_ctx_destroy""", """   NVK_ORACLE(CHANNEL, NULL, 0, ctx->ws_dev->fd, ctx->ws_ctx->channel, engines,
              ctx->ws_dev->info.cls_eng3d, ctx->ws_dev->info.cls_compute);

"""),
        (EXEC_IOCTL, EXEC_HEAD + EXEC_IOCTL + EXEC_REPLY),
        insert_before("      ctx->req_push[ctx->req.push_count++] =", """      ctx->oracle_push_map[ctx->req.push_count] = execs[i].oracle_map;
"""),
        (EMPTY_EXEC_IOCTL,
         """   const uint64_t capture = NVK_ORACLE(EXEC, NULL, 0, ctx->ws_dev->fd,
      empty.channel, 0, 0, 0);
""" + EMPTY_EXEC_IOCTL + EXEC_REPLY),
        (QUEUED_BIND_IOCTL, QUEUED_BIND_HEAD +
         """   if (capture) {
      for (unsigned i = 0; i < ctx->req.op_count; i++) {
         const struct drm_nouveau_vm_bind_op *op = &ctx->req_ops[i];
""" + "   " + BIND_OP.format(index="i").replace("\n                 ", "\n                    ") +
         """      }
   }
""" + QUEUED_BIND_IOCTL + BIND_REPLY),
    ],
    "nvkmd/nouveau/nvkmd_nouveau_va.c": [
        prepend_include('#include "nvkmd_nouveau.h"\n', BACKEND_INCLUDE),
        (DIRECT_BIND_IOCTL, DIRECT_BIND_HEAD + "   if (capture)\n" +
         BIND_OP.format(index=0) + DIRECT_BIND_IOCTL + BIND_REPLY),
    ],
    "nvk_queue.c": [
        insert_after("            .addr = push->addr,\n", "            .oracle_map = push->map,\n"),
        insert_after("      .addr = push_mem->va->addr,\n", "      .oracle_map = dw,\n"),
    ],
    "nvk_upload_queue.c": [
        insert_after("      .size_B = queue->mem_push_end - queue->mem_push_start,\n",
                     "      .oracle_map = (const char *)queue->mem->mem->map + queue->mem_push_start,\n"),
    ],
    "nvk_cmd_dispatch.c": [
        prepend_include('#include "nvk_cmd_buffer.h"\n'),
        insert_after("   memcpy(root_desc_map, root, sizeof(*root));\n", """
   NVK_ORACLE(ROOT, root, sizeof(*root), root_desc_addr,
              root->sets[0].base_addr, root->sets[0].size,
              offsetof(struct nvk_root_descriptor_table, sets));
"""),
        insert_after("""      result = nvk_cmd_buffer_upload_data(cmd, qmd, sizeof(qmd), 0x100, &qmd_addr);
      if (unlikely(result != VK_SUCCESS))
         return result;
""", """
      NVK_ORACLE(QMD, qmd, sizeof(qmd), qmd_addr, shader->hdr_addr, root_desc_addr,
                 global_size[0], global_size[1], global_size[2],
                 pdev->info.cls_compute, shader->info.cs.smem_size);
"""),
    ],
    "nvk_shader.c": [
        prepend_include('#include "nvk_cmd_buffer.h"\n'),
        insert_after("      shader->data_addr = shader->upload_addr + data_offset;\n", """
      NVK_ORACLE(PROGRAM, shader->code_ptr, shader->code_size,
                 shader->upload_addr + code_offset, shader->info.stage,
                 shader->upload_addr + hdr_offset, shader->info.sm, shader->info.num_gprs,
                 shader->info.num_control_barriers, shader->info.slm_size, shader->info.crs_size);
      if (hdr_size)
         NVK_ORACLE(HEADER, shader->info.hdr, hdr_size,
                    shader->upload_addr + hdr_offset, shader->info.stage);
      if (shader->data_size)
         NVK_ORACLE(SHADER_DATA, shader->data_ptr, shader->data_size,
                    shader->data_addr, shader->info.stage);
"""),
    ],
    "nvk_descriptor_set.c": [
        prepend_include('#include "nvkmd/nvkmd.h"\n'),
        insert_after("   const union nvk_buffer_descriptor desc = ssbo_desc(addr_range);\n   write_desc(set, binding, elem, &desc, sizeof(desc));\n", """   const struct nvk_descriptor_set_binding_layout *layout =
      &set->layout->binding[binding];
   const uint64_t desc_va = set->addr + layout->offset + elem * layout->stride;
   if (buffer != NULL && addr_range.range != 0)
      NVK_ORACLE(SSBO, &desc, sizeof(desc), set->addr, desc_va,
                 addr_range.addr, addr_range.range, (uintptr_t)buffer,
                 binding, elem);
"""),
    ],
    "nvk_cmd_copy.c": [
        prepend_include('#include "nvk_cmd_buffer.h"\n'),
        insert_after("      uint64_t size = region->size;\n", """
      NVK_ORACLE(BUFFER_COPY, NULL, 0, src_addr, dst_addr, size,
                 (uintptr_t)src, (uintptr_t)dst,
                 region->srcOffset, region->dstOffset,
                 (uintptr_t)cmd);
"""),
    ],
    "nvk_buffer.c": [
        prepend_include('#include "nvk_buffer.h"\n'),
        insert_after("      VkResult result = nvk_bind_buffer_memory(dev, &pBindInfos[i]);\n", """
      if (result == VK_SUCCESS) {
         VK_FROM_HANDLE(nvk_buffer, capture_buffer, pBindInfos[i].buffer);
         NVK_ORACLE(MEMORY_BIND, NULL, 0, (uintptr_t)capture_buffer,
                    (uintptr_t)pBindInfos[i].memory,
                    nvk_buffer_address(capture_buffer, 0),
                    pBindInfos[i].memoryOffset, capture_buffer->vk.size);
      }
"""),
    ],
    "nvk_device_memory.c": [
        prepend_include('#include "nvk_device_memory.h"\n'),
        insert_before("   if (pMemoryUnmapInfo->flags & VK_MEMORY_UNMAP_RESERVE_BIT_EXT) {", """   if (mem->mem->map != NULL && mem->mem->size_B >= 4096)
      NVK_ORACLE(MAPPED_READBACK, mem->mem->map, 4096,
                 (uintptr_t)pMemoryUnmapInfo->memory, mem->mem->size_B);

"""),
        insert_before("   nvkmd_mem_unref(mem->mem);\n\n   vk_device_memory_destroy",
                      "   nvk_oracle_target_retire(mem->mem);\n\n"),
    ],
    "nvk_cmd_draw.c": [
        prepend_include('#include "nvk_cmd_buffer.h"\n'),
        insert_after("      const uint32_t num_dw = size / sizeof(uint32_t);\n", """
      NVK_ORACLE(MME, dw, size, mme, mme_pos, pdev->info.cls_eng3d);
"""),
        insert_before("""         P_MTHD(p, NV9097, SET_COLOR_TARGET_A(i));
         P_NV9097_SET_COLOR_TARGET_A(p, i, addr >> 32);
""", """         const enum pipe_format capture_format =
            nvk_format_to_pipe_format(iview->vk.format);
         uint32_t capture_layout = (level->tiling.gob_type == NIL_GOB_TYPE_LINEAR) |
            ((plane == &image->linear_tiled_shadow) << 1) |
            ((uint32_t)nil_image->compressed << 2);
         NVK_ORACLE(TARGET, NULL, 0, addr, i, nil_format_to_color_target(capture_format),
                    level_extent_sa.width, level_extent_sa.height, level->row_stride_B,
                    layer_count, capture_layout);

"""),
    ],
    "nvk_image.c": [
        prepend_include('#include "nvk_image.h"\n'),
        insert_before(
            "   return VK_SUCCESS;\n}\n\nVKAPI_ATTR VkResult VKAPI_CALL\nnvk_BindImageMemory2",
            """   if (mem && !image->disjoint && image->plane_count == 1 &&
       image->vk.format == VK_FORMAT_R8G8B8A8_UNORM &&
       image->vk.extent.width == 4 && image->vk.extent.height == 4 &&
       image->vk.extent.depth == 1 &&
       image->vk.tiling == VK_IMAGE_TILING_OPTIMAL &&
       (image->vk.usage & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT))
      nvk_oracle_target_bind(mem->mem, image->planes[0].addr,
                             info->memoryOffset);

"""),
    ],
}


def prepare(source: Path, check_only=False):
    expected = json.loads((HERE / "mesa-sha256.json").read_text())
    if set(expected) != set(EDITS):
        raise ValueError("Mesa source pin list does not match patches")
    changes = {}
    for name, edits in EDITS.items():
        path = source / NVK / name
        original = path.read_bytes()
        if hashlib.sha256(original).hexdigest() != expected[name]:
            raise ValueError(f"Mesa 25.0.3 source hash mismatch for {path}")
        updated = original.decode()
        for old, new in edits:
            if updated.count(old) != 1:
                raise ValueError(f"patch anchor missing or ambiguous in {path}")
            updated = updated.replace(old, new, 1)
        changes[path] = updated.encode()
    for name in ("nvk_oracle_capture.c", "nvk_oracle_capture.h",
                 "nvk_oracle_target.c"):
        path = source / NVK / name
        if path.exists():
            raise ValueError(f"refusing to replace existing {path}")
        changes[path] = (HERE / name).read_bytes()
    if not check_only:
        for path, content in changes.items():
            path.write_bytes(content)
    return changes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mesa_tree", type=Path)
    parser.add_argument("--check", action="store_true", help="verify pins and anchors without writing")
    args = parser.parse_args()
    try:
        changes = prepare(args.mesa_tree, args.check)
    except (OSError, ValueError) as error:
        parser.exit(1, f"{error}\n")
    print(f"{'Checked' if args.check else 'Patched'} {len(changes)} Mesa paths")


if __name__ == "__main__":
    main()
