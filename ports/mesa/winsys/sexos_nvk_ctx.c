/* SPDX-License-Identifier: MIT */
#include "sexos_nvk_ctx.h"

bool
sexos_nvk_ctx_init(struct sexos_nvk_ctx *ctx, struct sexos_nvk3_ring *ring,
                   const struct sexos_nvk3_status *status,
                   const struct sexos_nvk3_port *port)
{
   *ctx = (struct sexos_nvk_ctx){0};
   if (!sexos_nvk3_writer_init(&ctx->writer, ring, status, port))
      return false;
   ctx->progress = sexos_nvk_progress_new(status);
   return ctx->progress != NULL;
}

void
sexos_nvk_ctx_finish(struct sexos_nvk_ctx *ctx)
{
   if (ctx->progress) {
      sexos_nvk_progress_close(ctx->progress);
      sexos_nvk_progress_unref(ctx->progress);
   }
   *ctx = (struct sexos_nvk_ctx){0};
}

static enum sexos_nvk_status
put(struct sexos_nvk_ctx *ctx, const struct sexos_nvk3_record *r)
{
   if (!sexos_nvk3_put(&ctx->writer, r))
      return SEXOS_NVK_LOST;
   ctx->open_batch = true;
   return SEXOS_NVK_OK;
}

enum sexos_nvk_status
sexos_nvk_ctx_exec(struct sexos_nvk_ctx *ctx, uint64_t gpu_va, uint32_t bytes, bool no_prefetch)
{
   if ((gpu_va | bytes) & 3 || bytes >= (UINT32_C(1) << 23))
      return SEXOS_NVK_INVALID;
   const struct sexos_nvk3_record r = { .op = SEXOS_NVK3_EXEC,
      .flags = no_prefetch ? SEXOS_NVK3_EXEC_NO_PREFETCH : 0, .w = { gpu_va, bytes } };
   return put(ctx, &r);
}

static bool
paged(uint64_t a, uint64_t b)
{
   return ((a | b) & (SEXOS_NVK_PAGE - 1)) == 0 && b != 0 && a + b > a;
}

enum sexos_nvk_status
sexos_nvk_ctx_bind(struct sexos_nvk_ctx *ctx, uint64_t gpu_va, const struct sexos_nvk_mem *mem,
                   uint64_t mem_offset, uint64_t bytes, uint32_t pte_kind)
{
   if (!paged(gpu_va, bytes) || (mem_offset & (SEXOS_NVK_PAGE - 1)) ||
       mem_offset > mem->size || bytes > mem->size - mem_offset)
      return SEXOS_NVK_INVALID;
   while (bytes) {
      uint64_t handle, handle_offset;
      const uint64_t n = sexos_nvk_mem_piece(mem, mem_offset, bytes, &handle, &handle_offset);
      if (n == 0)
         return SEXOS_NVK_INVALID;
      const struct sexos_nvk3_record r = { .op = SEXOS_NVK3_BIND, .flags = pte_kind,
         .w = { gpu_va, handle, handle_offset, n } };
      enum sexos_nvk_status s = put(ctx, &r);
      if (s != SEXOS_NVK_OK)
         return s;
      gpu_va += n; mem_offset += n; bytes -= n;
   }
   return SEXOS_NVK_OK;
}

enum sexos_nvk_status
sexos_nvk_ctx_unbind(struct sexos_nvk_ctx *ctx, uint64_t gpu_va, uint64_t bytes)
{
   if (!paged(gpu_va, bytes))
      return SEXOS_NVK_INVALID;
   const struct sexos_nvk3_record r = { .op = SEXOS_NVK3_UNBIND, .w = { gpu_va, 0, 0, bytes } };
   return put(ctx, &r);
}

enum sexos_nvk_status
sexos_nvk_ctx_sparse(struct sexos_nvk_ctx *ctx, uint64_t gpu_va, uint64_t bytes, bool on)
{
   if (!paged(gpu_va, bytes))
      return SEXOS_NVK_INVALID;
   const struct sexos_nvk3_record r = { .op = SEXOS_NVK3_SPARSE,
      .flags = on ? SEXOS_NVK3_SPARSE_ON : 0, .w = { gpu_va, 0, 0, bytes } };
   return put(ctx, &r);
}

enum sexos_nvk_status
sexos_nvk_ctx_wait(struct sexos_nvk_ctx *ctx, struct sexos_nvk_sync *sync, uint64_t value)
{
   struct sexos_nvk_progress *progress;
   uint64_t point;
   switch (sexos_nvk_sync_query(sync, value, &progress, &point)) {
   case SEXOS_NVK_SYNC_REACHED:     return SEXOS_NVK_OK;
   case SEXOS_NVK_SYNC_LOST:        return SEXOS_NVK_LOST;
   case SEXOS_NVK_SYNC_UNSUBMITTED: return SEXOS_NVK_BUSY;
   case SEXOS_NVK_SYNC_PENDING:     break;
   }
   /* Work on this same context already runs in order. */
   if (progress == ctx->progress)
      return SEXOS_NVK_OK;
   /* A point attached to a sync object is always sealed already (attach
    * happens in signal, after the seal), which is what the service requires. */
   const struct sexos_nvk3_record r = { .op = SEXOS_NVK3_WAIT, .w = { progress->context, point } };
   return put(ctx, &r);
}

enum sexos_nvk_status
sexos_nvk_ctx_seal(struct sexos_nvk_ctx *ctx, uint64_t *point)
{
   if (!ctx->open_batch) {
      *point = ctx->writer.point;
      return sexos_nvk3_lost(&ctx->writer) ? SEXOS_NVK_LOST : SEXOS_NVK_OK;
   }
   *point = sexos_nvk3_seal(&ctx->writer);
   if (*point == 0)
      return SEXOS_NVK_LOST;
   ctx->open_batch = false;
   return SEXOS_NVK_OK;
}

enum sexos_nvk_status
sexos_nvk_ctx_signal(struct sexos_nvk_ctx *ctx, struct sexos_nvk_sync *sync, uint64_t value)
{
   uint64_t point;
   enum sexos_nvk_status s = sexos_nvk_ctx_seal(ctx, &point);
   if (s != SEXOS_NVK_OK)
      return s;
   /* Point 0 means this context never ran anything: reached at once. */
   if (point == 0) {
      sexos_nvk_sync_signal(sync, value);
      return SEXOS_NVK_OK;
   }
   return sexos_nvk_sync_attach(sync, value, ctx->progress, point) ? SEXOS_NVK_OK
                                                                  : SEXOS_NVK_NO_MEMORY;
}
