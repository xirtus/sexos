/* SPDX-License-Identifier: MIT */
#include "sexos_nvk_mem.h"
#include <stdlib.h>
#include <string.h>

void
sexos_nvk_heap_init(struct sexos_nvk_heap *heap, const struct sexos_nvk_mem_port *port)
{
   *heap = (struct sexos_nvk_heap){ .port = *port };
}

static struct sexos_nvk_chunk *
chunk_new(struct sexos_nvk_heap *heap, uint64_t bytes, bool slab, enum sexos_nvk_status *status)
{
   struct sexos_nvk_chunk *c = calloc(1, sizeof(*c));
   if (!c) { *status = SEXOS_NVK_NO_MEMORY; return NULL; }
   c->pages = heap->port.pages_alloc(heap->port.user, bytes);
   if (!c->pages) { free(c); *status = SEXOS_NVK_NO_MEMORY; return NULL; }
   *status = heap->port.pin(heap->port.user, c->pages, bytes, &c->handle);
   if (*status != SEXOS_NVK_OK) {
      heap->port.pages_free(heap->port.user, c->pages, bytes);
      free(c);
      return NULL;
   }
   c->bytes = bytes;
   c->slab = slab;
   heap->pinned_bytes += bytes;
   return c;
}

/* The pages go back to the program only after the service has let go. */
static void
chunk_retire(struct sexos_nvk_heap *heap, struct sexos_nvk_chunk *c)
{
   enum sexos_nvk_status s = heap->port.unpin(heap->port.user, c->handle);
   if (s == SEXOS_NVK_BUSY) {
      c->next = heap->retired;
      heap->retired = c;
      return;
   }
   heap->pinned_bytes -= c->bytes;
   /* After a lost service the kernel has already pointed the GPU's view of
    * these pages elsewhere, so the program may reuse them. */
   if (!c->run) {
      heap->port.pages_free(heap->port.user, c->pages, c->bytes);
   } else if (--c->run->pinned == 0) {
      heap->port.pages_free(heap->port.user, c->run->pages, c->run->bytes);
      free(c->run);
   }
   free(c);
}

void
sexos_nvk_heap_collect(struct sexos_nvk_heap *heap)
{
   struct sexos_nvk_chunk *list = heap->retired;
   heap->retired = NULL;
   while (list) {
      struct sexos_nvk_chunk *next = list->next;
      chunk_retire(heap, list);
      list = next;
   }
}

bool
sexos_nvk_heap_finish(struct sexos_nvk_heap *heap)
{
   while (heap->slabs) {
      struct sexos_nvk_chunk *c = heap->slabs;
      heap->slabs = c->next;
      chunk_retire(heap, c);
   }
   sexos_nvk_heap_collect(heap);
   return heap->retired == NULL;
}

static bool
run_free(const struct sexos_nvk_chunk *c, uint32_t first, uint32_t pages)
{
   for (uint32_t p = first; p < first + pages; p++)
      if (c->used[p / 64] >> (p % 64) & 1)
         return false;
   return true;
}

static void
run_mark(struct sexos_nvk_chunk *c, uint32_t first, uint32_t pages, bool used)
{
   for (uint32_t p = first; p < first + pages; p++) {
      if (used) c->used[p / 64] |= UINT64_C(1) << (p % 64);
      else      c->used[p / 64] &= ~(UINT64_C(1) << (p % 64));
   }
   if (used) c->used_pages += pages; else c->used_pages -= pages;
}

/* First fit. The alignment is of the CPU address; slabs are 16 MiB aligned
 * by the port or not, so it is computed from the real address. */
static bool
slab_take(struct sexos_nvk_chunk *c, uint32_t pages, uint64_t align, uint32_t *first_out)
{
   if (SEXOS_NVK_CHUNK_PAGES - c->used_pages < pages)
      return false;
   const uint64_t base = (uint64_t)(uintptr_t)c->pages;
   for (uint64_t addr = (base + align - 1) & ~(align - 1);
        addr + pages * SEXOS_NVK_PAGE <= base + c->bytes; addr += align) {
      uint32_t first = (uint32_t)((addr - base) / SEXOS_NVK_PAGE);
      if (run_free(c, first, pages)) {
         run_mark(c, first, pages, true);
         *first_out = first;
         return true;
      }
   }
   return false;
}

enum sexos_nvk_status
sexos_nvk_mem_alloc(struct sexos_nvk_heap *heap, uint64_t size, uint64_t align,
                    struct sexos_nvk_mem *mem)
{
   *mem = (struct sexos_nvk_mem){0};
   if (size == 0 || size > UINT64_MAX - SEXOS_NVK_PAGE || align == 0 ||
       (align & (align - 1)) || align > SEXOS_NVK_CHUNK_BYTES)
      return SEXOS_NVK_INVALID;
   if (align < SEXOS_NVK_PAGE) align = SEXOS_NVK_PAGE;
   size = (size + SEXOS_NVK_PAGE - 1) & ~(SEXOS_NVK_PAGE - 1);
   enum sexos_nvk_status status = SEXOS_NVK_OK;

   if (size <= SEXOS_NVK_SLAB_MAX && align <= SEXOS_NVK_SLAB_MAX) {
      const uint32_t pages = (uint32_t)(size / SEXOS_NVK_PAGE);
      struct sexos_nvk_chunk *c;
      uint32_t first = 0;
      for (c = heap->slabs; c; c = c->next)
         if (slab_take(c, pages, align, &first))
            break;
      if (!c) {
         c = chunk_new(heap, SEXOS_NVK_CHUNK_BYTES, true, &status);
         if (!c) return status;
         c->next = heap->slabs;
         heap->slabs = c;
         if (!slab_take(c, pages, align, &first))
            return SEXOS_NVK_INVALID; /* cannot happen: an empty slab fits 4 MiB */
      }
      mem->chunks = malloc(sizeof(*mem->chunks));
      if (!mem->chunks) { run_mark(c, first, pages, false); return SEXOS_NVK_NO_MEMORY; }
      mem->chunks[0] = c;
      mem->count = 1;
      mem->offset = (uint64_t)first * SEXOS_NVK_PAGE;
      mem->map = (char *)c->pages + mem->offset;
      mem->size = size;
      return SEXOS_NVK_OK;
   }

   /* A large object is one run of program memory lent in 16 MiB steps, so its
    * CPU address is contiguous. Over-allocate to honour big alignments. */
   const uint64_t count = (size + SEXOS_NVK_CHUNK_BYTES - 1) / SEXOS_NVK_CHUNK_BYTES;
   if (count > UINT32_MAX) return SEXOS_NVK_INVALID;
   const uint64_t slack = align > SEXOS_NVK_PAGE ? align : 0;
   struct sexos_nvk_run *run = calloc(1, sizeof(*run));
   mem->chunks = calloc(count, sizeof(*mem->chunks));
   if (run) {
      run->bytes = size + slack;
      run->pages = heap->port.pages_alloc(heap->port.user, run->bytes);
   }
   if (!run || !mem->chunks || !run->pages) {
      if (run && run->pages) heap->port.pages_free(heap->port.user, run->pages, run->bytes);
      free(run);
      free(mem->chunks);
      *mem = (struct sexos_nvk_mem){0};
      return SEXOS_NVK_NO_MEMORY;
   }
   const uint64_t start = ((uint64_t)(uintptr_t)run->pages + align - 1) & ~(align - 1);
   for (uint64_t i = 0; i < count; i++) {
      struct sexos_nvk_chunk *c = calloc(1, sizeof(*c));
      if (!c) { status = SEXOS_NVK_NO_MEMORY; break; }
      c->pages = (void *)(uintptr_t)(start + i * SEXOS_NVK_CHUNK_BYTES);
      c->bytes = i + 1 < count ? SEXOS_NVK_CHUNK_BYTES : size - i * SEXOS_NVK_CHUNK_BYTES;
      status = heap->port.pin(heap->port.user, c->pages, c->bytes, &c->handle);
      if (status != SEXOS_NVK_OK) { free(c); break; }
      c->run = run;
      run->pinned++;
      heap->pinned_bytes += c->bytes;
      mem->chunks[mem->count++] = c;
   }
   if (status != SEXOS_NVK_OK) {
      if (mem->count == 0) {
         heap->port.pages_free(heap->port.user, run->pages, run->bytes);
         free(run);
      }
      for (uint32_t i = 0; i < mem->count; i++)
         chunk_retire(heap, mem->chunks[i]);
      free(mem->chunks);
      *mem = (struct sexos_nvk_mem){0};
      return status;
   }
   mem->map = (void *)(uintptr_t)start;
   mem->size = size;
   return SEXOS_NVK_OK;
}

void
sexos_nvk_mem_free(struct sexos_nvk_heap *heap, struct sexos_nvk_mem *mem)
{
   if (!mem->chunks)
      return;
   struct sexos_nvk_chunk *c0 = mem->chunks[0];
   if (c0->slab) {
      run_mark(c0, (uint32_t)(mem->offset / SEXOS_NVK_PAGE),
               (uint32_t)(mem->size / SEXOS_NVK_PAGE), false);
      /* Give an empty slab back unless it is the only one. */
      if (c0->used_pages == 0 && (heap->slabs != c0 || c0->next)) {
         struct sexos_nvk_chunk **link = &heap->slabs;
         while (*link != c0) link = &(*link)->next;
         *link = c0->next;
         chunk_retire(heap, c0);
      }
   } else {
      /* Chunks the service still uses wait on the retired list; the run goes
       * back to the program when the last of them is let go. */
      for (uint32_t i = 0; i < mem->count; i++)
         chunk_retire(heap, mem->chunks[i]);
   }
   free(mem->chunks);
   *mem = (struct sexos_nvk_mem){0};
}

uint64_t
sexos_nvk_mem_piece(const struct sexos_nvk_mem *mem, uint64_t mem_offset, uint64_t bytes,
                    uint64_t *handle, uint64_t *handle_offset)
{
   if (!mem->chunks || mem_offset >= mem->size || bytes == 0)
      return 0;
   if (bytes > mem->size - mem_offset)
      bytes = mem->size - mem_offset;
   if (mem->chunks[0]->slab) {
      *handle = mem->chunks[0]->handle;
      *handle_offset = mem->offset + mem_offset;
      return bytes;
   }
   const uint64_t i = mem_offset / SEXOS_NVK_CHUNK_BYTES;
   const uint64_t in = mem_offset % SEXOS_NVK_CHUNK_BYTES;
   *handle = mem->chunks[i]->handle;
   *handle_offset = in;
   const uint64_t room = mem->chunks[i]->bytes - in;
   return bytes < room ? bytes : room;
}
