/* SPDX-License-Identifier: MIT */
#ifndef NVK_ORACLE_CAPTURE_H
#define NVK_ORACLE_CAPTURE_H

#include <stddef.h>
#include <stdint.h>

enum nvk_oracle_kind {
   NVK_ORACLE_EXEC = 1,
   NVK_ORACLE_PUSH,
   NVK_ORACLE_EXEC_RESULT,
   NVK_ORACLE_BIND,
   NVK_ORACLE_BIND_OP,
   NVK_ORACLE_BIND_RESULT,
   NVK_ORACLE_QMD,
   NVK_ORACLE_ROOT,
   NVK_ORACLE_PROGRAM,
   NVK_ORACLE_HEADER,
   NVK_ORACLE_SHADER_DATA,
   NVK_ORACLE_TARGET,
   NVK_ORACLE_MME,
   NVK_ORACLE_END,
   NVK_ORACLE_CHANNEL,
   NVK_ORACLE_SSBO,
   NVK_ORACLE_BUFFER_COPY,
   NVK_ORACLE_MEMORY_BIND,
   NVK_ORACLE_MAPPED_READBACK,
   NVK_ORACLE_TARGET_OWNER,
   NVK_ORACLE_TARGET_RAW,
   NVK_ORACLE_TARGET_RAW_UNAVAILABLE,
};

struct nvkmd_mem;
void nvk_oracle_target_bind(struct nvkmd_mem *mem, uint64_t va, uint64_t offset);
void nvk_oracle_target_retire(struct nvkmd_mem *mem);

uint64_t nvk_oracle_record(enum nvk_oracle_kind kind, const void *data,
                           size_t size, const uint64_t fields[8]);

#define NVK_ORACLE(kind, data, size, ...) \
   nvk_oracle_record(NVK_ORACLE_##kind, data, size, \
                     (const uint64_t[8]){ __VA_ARGS__ })

#endif
