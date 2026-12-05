/* SPDX-License-Identifier: MIT */
/* Host test: the pinned-memory heap against a model of pin and unpin. */
#include "sexos_nvk_mem.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define PINS 64
static struct { void *pages; uint64_t bytes; bool live, busy; } pins[PINS];
static unsigned live_pins, quota = PINS;
static uint64_t program_bytes;

static void *pages_alloc(void *u, uint64_t bytes)
{
   (void)u;
   void *p = aligned_alloc(4096, bytes);
   if (p) { memset(p, 0, bytes); program_bytes += bytes; }
   return p;
}
static void pages_free(void *u, void *p, uint64_t bytes)
{
   (void)u;
   /* Memory the service still pins must never go back to the program. */
   for (unsigned i = 0; i < PINS; i++)
      assert(!pins[i].live || (char *)pins[i].pages + pins[i].bytes <= (char *)p ||
             (char *)p + bytes <= (char *)pins[i].pages);
   program_bytes -= bytes;
   free(p);
}
static enum sexos_nvk_status pin(void *u, void *pages, uint64_t bytes, uint64_t *handle)
{
   (void)u;
   assert(bytes && bytes <= SEXOS_NVK_CHUNK_BYTES && bytes % 4096 == 0 && (uintptr_t)pages % 4096 == 0);
   if (live_pins >= quota) return SEXOS_NVK_NO_QUOTA;
   for (unsigned i = 0; i < PINS; i++)
      if (!pins[i].live) {
         pins[i].pages = pages; pins[i].bytes = bytes; pins[i].live = true; pins[i].busy = false;
         live_pins++;
         *handle = 100 + i;
         return SEXOS_NVK_OK;
      }
   return SEXOS_NVK_NO_QUOTA;
}
static enum sexos_nvk_status unpin(void *u, uint64_t handle)
{
   (void)u;
   unsigned i = (unsigned)(handle - 100);
   assert(i < PINS && pins[i].live);
   if (pins[i].busy) return SEXOS_NVK_BUSY;
   pins[i].live = false;
   live_pins--;
   return SEXOS_NVK_OK;
}

int main(void)
{
   struct sexos_nvk_heap heap;
   const struct sexos_nvk_mem_port port = { pages_alloc, pages_free, pin, unpin, NULL };
   sexos_nvk_heap_init(&heap, &port);
   struct sexos_nvk_mem m[8];
   uint64_t h, off;

   /* Mesa's device start-up mix shares one slab and one loan. */
   const uint64_t sizes[6] = { 4096, 32768, 131072, 4096, 65536, 16384 };
   for (int i = 0; i < 6; i++) {
      assert(sexos_nvk_mem_alloc(&heap, sizes[i], i == 1 || i == 2 ? 256 : 4096, &m[i]) == SEXOS_NVK_OK);
      assert(m[i].size == sizes[i] && (uintptr_t)m[i].map % 4096 == 0);
      memset(m[i].map, 0x40 + i, m[i].size); /* the pointer is real memory */
   }
   assert(live_pins == 1 && heap.pinned_bytes == SEXOS_NVK_CHUNK_BYTES);
   for (int i = 0; i < 6; i++)
      for (int j = 0; j < i; j++)
         assert((char *)m[j].map + m[j].size <= (char *)m[i].map ||
                (char *)m[i].map + m[i].size <= (char *)m[j].map);
   assert(sexos_nvk_mem_piece(&m[2], 4096, 8192, &h, &off) == 8192 && h == 100);
   assert((char *)pins[0].pages + off == (char *)m[2].map + 4096);
   assert(sexos_nvk_mem_piece(&m[2], 131072, 1, &h, &off) == 0);

   /* Odd sizes round up to pages; bad requests are refused. */
   assert(sexos_nvk_mem_alloc(&heap, 5000, 1, &m[6]) == SEXOS_NVK_OK && m[6].size == 8192);
   assert(sexos_nvk_mem_alloc(&heap, 0, 4096, &m[7]) == SEXOS_NVK_INVALID);
   assert(sexos_nvk_mem_alloc(&heap, 4096, 3000, &m[7]) == SEXOS_NVK_INVALID);
   /* An aligned slab object really is aligned. */
   assert(sexos_nvk_mem_alloc(&heap, 4096, 1 << 20, &m[7]) == SEXOS_NVK_OK);
   assert((uintptr_t)m[7].map % (1 << 20) == 0);
   sexos_nvk_mem_free(&heap, &m[7]);
   sexos_nvk_mem_free(&heap, &m[7]); /* twice is harmless */

   /* Freed slab space is reused, not leaked. */
   void *was = m[2].map;
   sexos_nvk_mem_free(&heap, &m[2]);
   assert(sexos_nvk_mem_alloc(&heap, 131072, 4096, &m[2]) == SEXOS_NVK_OK && m[2].map == was);

   /* A 40 MiB object: three loans, one contiguous pointer, binds split at
    * 16 MiB boundaries. */
   struct sexos_nvk_mem big;
   assert(sexos_nvk_mem_alloc(&heap, 40u << 20, 4096, &big) == SEXOS_NVK_OK);
   assert(big.count == 3 && live_pins == 4);
   ((char *)big.map)[(40u << 20) - 1] = 1;
   uint64_t done = 0, pieces = 0;
   while (done < big.size) {
      uint64_t n = sexos_nvk_mem_piece(&big, done, big.size - done, &h, &off);
      assert(n && n <= SEXOS_NVK_CHUNK_BYTES && off == 0);
      done += n; pieces++;
   }
   assert(pieces == 3);
   assert(sexos_nvk_mem_piece(&big, (16u << 20) - 4096, 8192, &h, &off) == 4096 && off == (16u << 20) - 4096);

   /* The GPU still uses the middle chunk: its memory must stay with the
    * service (pages_free asserts that) until a later collect. */
   pins[big.chunks[1]->handle - 100].busy = true;
   unsigned busy_pin = (unsigned)(big.chunks[1]->handle - 100);
   uint64_t before = program_bytes;
   sexos_nvk_mem_free(&heap, &big);
   assert(live_pins == 2 && program_bytes == before && heap.retired);
   sexos_nvk_heap_collect(&heap);
   assert(live_pins == 2 && heap.retired);
   pins[busy_pin].busy = false;
   sexos_nvk_heap_collect(&heap);
   assert(live_pins == 1 && !heap.retired && program_bytes == before - (40u << 20));

   /* Quota: a refused pin leaves nothing behind. */
   quota = 2;
   assert(sexos_nvk_mem_alloc(&heap, 40u << 20, 4096, &big) == SEXOS_NVK_NO_QUOTA);
   assert(live_pins == 1 && program_bytes == before - (40u << 20) && !big.chunks);
   quota = PINS;

   /* A big alignment on a large object. */
   assert(sexos_nvk_mem_alloc(&heap, 20u << 20, 2u << 20, &big) == SEXOS_NVK_OK);
   assert((uintptr_t)big.map % (2u << 20) == 0 && big.count == 2);
   sexos_nvk_mem_free(&heap, &big);

   /* A second slab appears when the first is full and goes away when empty. */
   struct sexos_nvk_mem fill[5];
   for (int i = 0; i < 5; i++)
      assert(sexos_nvk_mem_alloc(&heap, 4u << 20, 4096, &fill[i]) == SEXOS_NVK_OK);
   assert(live_pins == 2);
   for (int i = 0; i < 5; i++) sexos_nvk_mem_free(&heap, &fill[i]);
   assert(live_pins == 1);

   for (int i = 0; i < 7; i++) sexos_nvk_mem_free(&heap, &m[i]);
   assert(sexos_nvk_heap_finish(&heap) && live_pins == 0 && program_bytes == 0 && heap.pinned_bytes == 0);
   puts("mem ok");
   return 0;
}
