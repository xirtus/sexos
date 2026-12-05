/* SPDX-License-Identifier: MIT */
/* Host test: two contexts of one program against a model service that
 * orders WAIT the agreed way (only on sealed points of a known context). */
#include "sexos_nvk_ctx.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct model {
   struct sexos_nvk3_ring ring;
   struct sexos_nvk3_status status;
   uint64_t sealed;       /* last sealed point seen */
   uint64_t blocked_on;   /* point of the other context this batch waits for */
   unsigned execs, binds, waits;
   uint64_t bound_bytes;
};
static struct model A, B;

/* Consume records; a batch behind a WAIT completes only when the other
 * context has completed that point. `gpu` = how far the GPU may run. */
static void serve(struct model *m, struct model *other)
{
   uint32_t tail = __atomic_load_n(&m->ring.tail, __ATOMIC_SEQ_CST);
   while (m->status.head != tail) {
      struct sexos_nvk3_record r;
      memcpy(&r, &m->ring.records[m->status.head % SEXOS_NVK3_RECORDS], sizeof(r));
      switch (r.op) {
      case SEXOS_NVK3_EXEC: m->execs++; break;
      case SEXOS_NVK3_BIND: m->binds++; m->bound_bytes += r.w[3]; break;
      case SEXOS_NVK3_UNBIND: case SEXOS_NVK3_SPARSE: break;
      case SEXOS_NVK3_WAIT:
         /* Unknown context or unsealed point: refused, context lost. */
         if (r.w[0] != other->status.context || r.w[1] > other->sealed) {
            m->status.lost = SEXOS_NVK3_LOST_RECORD; return;
         }
         m->waits++;
         if (r.w[1] > m->blocked_on) m->blocked_on = r.w[1];
         break;
      case SEXOS_NVK3_SEAL:
         if (r.w[0] != m->sealed + 1) { m->status.lost = SEXOS_NVK3_LOST_RECORD; return; }
         if (other->status.completed < m->blocked_on) return; /* GPU-side acquire holds */
         m->sealed = r.w[0];
         m->status.completed = r.w[0];
         m->blocked_on = 0;
         break;
      default: m->status.lost = SEXOS_NVK3_LOST_RECORD; return;
      }
      m->status.head++;
   }
}
static bool b_runs = true;
static void kick(void *u) { if (u == &A) serve(&A, &B); else if (b_runs) serve(&B, &A); }
static void yield(void *u) { kick(u); }

static void *pages_alloc(void *u, uint64_t n) { (void)u; void *p = aligned_alloc(4096, n); memset(p, 0, n); return p; }
static void pages_free(void *u, void *p, uint64_t n) { (void)u; (void)n; free(p); }
static uint64_t next_handle = 1;
static enum sexos_nvk_status pin(void *u, void *p, uint64_t n, uint64_t *h) { (void)u; (void)p; (void)n; *h = next_handle++; return SEXOS_NVK_OK; }
static enum sexos_nvk_status unpin(void *u, uint64_t h) { (void)u; (void)h; return SEXOS_NVK_OK; }

int main(void)
{
   A.status = (struct sexos_nvk3_status){ .magic = SEXOS_NVK3_MAGIC, .version = 3, .epoch = 1, .context = 1 };
   B.status = A.status; B.status.context = 2;
   struct sexos_nvk_ctx a, b;
   const struct sexos_nvk3_port pa = { kick, yield, &A }, pb = { kick, yield, &B };
   assert(sexos_nvk_ctx_init(&a, &A.ring, &A.status, &pa));
   assert(sexos_nvk_ctx_init(&b, &B.ring, &B.status, &pb));

   struct sexos_nvk_heap heap;
   const struct sexos_nvk_mem_port mp = { pages_alloc, pages_free, pin, unpin, NULL };
   sexos_nvk_heap_init(&heap, &mp);
   struct sexos_nvk_mem big;
   assert(sexos_nvk_mem_alloc(&heap, 40u << 20, 4096, &big) == SEXOS_NVK_OK);

   /* Bad requests never reach the ring. */
   assert(sexos_nvk_ctx_exec(&a, 0x120000002, 64, false) == SEXOS_NVK_INVALID);
   assert(sexos_nvk_ctx_exec(&a, 0x120000000, 1u << 23, false) == SEXOS_NVK_INVALID);
   assert(sexos_nvk_ctx_bind(&a, 0x120000000, &big, 0, (40u << 20) + 4096, 0) == SEXOS_NVK_INVALID);
   assert(sexos_nvk_ctx_unbind(&a, 0x120000100, 4096) == SEXOS_NVK_INVALID);
   assert(!a.open_batch);

   /* A signal with nothing ever run completes at once. */
   struct sexos_nvk_sync s0;
   sexos_nvk_sync_init(&s0, 0);
   assert(sexos_nvk_ctx_signal(&a, &s0, 1) == SEXOS_NVK_OK && sexos_nvk_sync_value(&s0) == 1);

   /* Context A (bind context): a bind across the three chunks of a 40 MiB
    * object becomes three records, then a signal on a fence. */
   struct sexos_nvk_sync fence;
   sexos_nvk_sync_init(&fence, 0);
   assert(sexos_nvk_ctx_bind(&a, 0x120000000, &big, 0, 40u << 20, 0) == SEXOS_NVK_OK);
   assert(sexos_nvk_ctx_signal(&a, &fence, 1) == SEXOS_NVK_OK);
   assert(A.binds == 3 && A.bound_bytes == 40u << 20 && sexos_nvk_sync_value(&fence) == 1);

   /* B waits for work on A that the GPU has not finished: B's batch is
    * held behind it and completes only after A does. */
   b_runs = false; /* B's service is asleep while we build */
   struct sexos_nvk_sync sem, done;
   sexos_nvk_sync_init(&sem, 0);
   sexos_nvk_sync_init(&done, 0);
   /* Nothing submitted reaches the semaphore yet: the caller must retry. */
   assert(sexos_nvk_ctx_wait(&b, &sem, 1) == SEXOS_NVK_BUSY);
   A.status.awake = 1; /* A's service will not be kicked: its batch stays queued */
   assert(sexos_nvk_ctx_exec(&a, 0x120000000, 64, false) == SEXOS_NVK_OK);
   assert(sexos_nvk_ctx_signal(&a, &sem, 1) == SEXOS_NVK_OK);
   assert(sexos_nvk_sync_value(&sem) == 0);
   assert(sexos_nvk_ctx_wait(&b, &sem, 1) == SEXOS_NVK_OK);
   assert(sexos_nvk_ctx_exec(&b, 0x120001000, 128, true) == SEXOS_NVK_OK);
   assert(sexos_nvk_ctx_signal(&b, &done, 1) == SEXOS_NVK_OK);
   /* A's SEAL is in its ring but the service has not looked: B's WAIT names
    * a point that IS sealed from the program's side. The service must see
    * A's seal before B's wait; it serves contexts in arrival order. */
   serve(&A, &B);
   b_runs = true;
   serve(&B, &A);
   assert(B.waits == 1 && B.status.lost == 0);
   assert(sexos_nvk_sync_value(&sem) == 1 && sexos_nvk_sync_value(&done) == 1);

   /* A wait on the same context needs no record. */
   unsigned waits_before = A.waits;
   A.status.awake = 0;
   assert(sexos_nvk_ctx_exec(&a, 0x120000000, 64, false) == SEXOS_NVK_OK);
   struct sexos_nvk_sync self;
   sexos_nvk_sync_init(&self, 0);
   A.status.awake = 1;
   assert(sexos_nvk_ctx_signal(&a, &self, 1) == SEXOS_NVK_OK);
   assert(sexos_nvk_ctx_wait(&a, &self, 1) == SEXOS_NVK_OK && A.waits == waits_before && !a.open_batch);
   serve(&A, &B);

   /* Loss is reported by every operation, and sync objects outlive contexts. */
   assert(sexos_nvk_ctx_exec(&b, 0x120000000, 64, false) == SEXOS_NVK_OK);
   struct sexos_nvk_sync late;
   sexos_nvk_sync_init(&late, 0);
   b_runs = false;
   assert(sexos_nvk_ctx_signal(&b, &late, 1) == SEXOS_NVK_OK);
   B.status.lost = SEXOS_NVK3_LOST_FAULT;
   uint64_t point;
   assert(sexos_nvk_ctx_exec(&b, 0x120000000, 64, false) == SEXOS_NVK_LOST);
   assert(sexos_nvk_ctx_seal(&b, &point) == SEXOS_NVK_LOST);
   sexos_nvk_ctx_finish(&b);
   memset(&B, 0xff, sizeof(B)); /* the pages are gone */
   struct sexos_nvk_progress *p;
   assert(sexos_nvk_sync_query(&late, 1, &p, &point) == SEXOS_NVK_SYNC_LOST);
   assert(sexos_nvk_ctx_wait(&a, &late, 1) == SEXOS_NVK_LOST);

   sexos_nvk_sync_finish(&late); sexos_nvk_sync_finish(&self); sexos_nvk_sync_finish(&sem);
   sexos_nvk_sync_finish(&done); sexos_nvk_sync_finish(&fence); sexos_nvk_sync_finish(&s0);
   sexos_nvk_ctx_finish(&a);
   sexos_nvk_mem_free(&heap, &big);
   assert(sexos_nvk_heap_finish(&heap));
   puts("ctx ok");
   return 0;
}
