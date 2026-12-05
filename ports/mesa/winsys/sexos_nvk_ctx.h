/* SPDX-License-Identifier: MIT */
/* One NVK context on SexOS: a ring writer plus the context's completion
 * state, with the operations Mesa's nvkmd context needs. The caller holds
 * the context's lock around every call. No Mesa types here. */
#ifndef SEXOS_NVK_CTX_H
#define SEXOS_NVK_CTX_H 1

#include "sexos_nvk_mem.h"
#include "sexos_nvk_ring.h"
#include "sexos_nvk_sync.h"

struct sexos_nvk_ctx {
   struct sexos_nvk3_writer writer;
   struct sexos_nvk_progress *progress;
   bool open_batch;      /* records written since the last seal */
};

bool sexos_nvk_ctx_init(struct sexos_nvk_ctx *ctx, struct sexos_nvk3_ring *ring,
                        const struct sexos_nvk3_status *status,
                        const struct sexos_nvk3_port *port);
/* Call after the context is idle or lost, before the pages are returned. */
void sexos_nvk_ctx_finish(struct sexos_nvk_ctx *ctx);

enum sexos_nvk_status sexos_nvk_ctx_exec(struct sexos_nvk_ctx *ctx, uint64_t gpu_va,
                                         uint32_t bytes, bool no_prefetch);
/* Maps `bytes` of `mem` from `mem_offset` at `gpu_va`; split into one record
 * per pinned chunk. All three are multiples of the page size. */
enum sexos_nvk_status sexos_nvk_ctx_bind(struct sexos_nvk_ctx *ctx, uint64_t gpu_va,
                                         const struct sexos_nvk_mem *mem, uint64_t mem_offset,
                                         uint64_t bytes, uint32_t pte_kind);
enum sexos_nvk_status sexos_nvk_ctx_unbind(struct sexos_nvk_ctx *ctx, uint64_t gpu_va, uint64_t bytes);
enum sexos_nvk_status sexos_nvk_ctx_sparse(struct sexos_nvk_ctx *ctx, uint64_t gpu_va,
                                           uint64_t bytes, bool on);
/* The rest of this batch runs after `sync` has reached `value`.
 * SEXOS_NVK_OK also when nothing needs waiting for. SEXOS_NVK_BUSY: nothing
 * submitted reaches that value yet, so the caller must submit later. */
enum sexos_nvk_status sexos_nvk_ctx_wait(struct sexos_nvk_ctx *ctx, struct sexos_nvk_sync *sync,
                                         uint64_t value);
/* Ends the batch. `*point` is the context point that completes it; with
 * nothing written since the last seal it is the last sealed point (0 if the
 * context never ran anything, which every reader treats as reached). */
enum sexos_nvk_status sexos_nvk_ctx_seal(struct sexos_nvk_ctx *ctx, uint64_t *point);
/* Ends the batch and makes `sync` reach `value` when it completes. */
enum sexos_nvk_status sexos_nvk_ctx_signal(struct sexos_nvk_ctx *ctx, struct sexos_nvk_sync *sync,
                                           uint64_t value);

#endif
