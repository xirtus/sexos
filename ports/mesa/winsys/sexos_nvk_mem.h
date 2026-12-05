/* SPDX-License-Identifier: MIT */
/* NVK memory objects on SexOS: the program's own pages, pinned for the GPU.
 *
 * A Vulkan memory object here is ordinary page-aligned program memory. The
 * GPU service pins it and lends it to the GPU's IOMMU domain, so the CPU
 * pointer is the allocation itself and mapping costs nothing. The kernel
 * lends at most 16 MiB per loan and a GPU domain has a bounded number of
 * loans, so small objects are carved out of 16 MiB slabs (one loan each) and
 * large objects are made of whole 16 MiB chunks.
 *
 * No Mesa types here: nvkmd glue sits on top, host tests underneath.
 */
#ifndef SEXOS_NVK_MEM_H
#define SEXOS_NVK_MEM_H 1

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define SEXOS_NVK_PAGE        UINT64_C(4096)
#define SEXOS_NVK_CHUNK_BYTES (UINT64_C(16) << 20) /* kernel limit per loan */
#define SEXOS_NVK_CHUNK_PAGES (SEXOS_NVK_CHUNK_BYTES / SEXOS_NVK_PAGE)
/* Objects up to this size share slabs; larger ones own their chunks. */
#define SEXOS_NVK_SLAB_MAX    (UINT64_C(4) << 20)

enum sexos_nvk_status {
   SEXOS_NVK_OK = 0,
   SEXOS_NVK_NO_MEMORY,   /* the program has no more memory */
   SEXOS_NVK_NO_QUOTA,    /* the service or kernel refused the pin: quota */
   SEXOS_NVK_BUSY,        /* unpin refused: still bound or in use by the GPU */
   SEXOS_NVK_LOST,        /* service or GPU restarted */
   SEXOS_NVK_INVALID,
};

/* What the allocator needs from the platform. */
struct sexos_nvk_mem_port {
   /* Page-aligned, zeroed program memory that `pin` can lend (heap grown by
    * the program's own run), and its release. */
   void *(*pages_alloc)(void *user, uint64_t bytes);
   void (*pages_free)(void *user, void *pages, uint64_t bytes);
   /* Offer `bytes` at `pages` to the GPU service and have it pinned, read and
    * write. At most SEXOS_NVK_CHUNK_BYTES. Gives the object handle that BIND
    * records name. */
   enum sexos_nvk_status (*pin)(void *user, void *pages, uint64_t bytes, uint64_t *handle);
   /* Ends the pin. SEXOS_NVK_BUSY while the GPU may still use it. */
   enum sexos_nvk_status (*unpin)(void *user, uint64_t handle);
   void *user;
};

/* The program memory behind a large object: returned to the program when the
 * service has let go of every chunk of it. */
struct sexos_nvk_run {
   void *pages;
   uint64_t bytes;
   uint32_t pinned;
};

struct sexos_nvk_chunk {
   struct sexos_nvk_chunk *next;
   struct sexos_nvk_run *run;   /* large objects; a slab owns its pages */
   void *pages;
   uint64_t bytes;
   uint64_t handle;
   /* Slabs only: one bit per page in use, and the count. */
   uint64_t used[SEXOS_NVK_CHUNK_PAGES / 64];
   uint32_t used_pages;
   bool slab;
};

struct sexos_nvk_mem {
   void *map;              /* CPU address of the whole object */
   uint64_t size;          /* bytes, a multiple of the page size */
   /* Large object: `count` chunks back the object in order, 16 MiB each
    * except the last. Slab object: one chunk, starting `offset` bytes in. */
   struct sexos_nvk_chunk **chunks;
   uint32_t count;
   uint64_t offset;
};

/* A freed sexos_nvk_mem is all zero; freeing it again does nothing. */

struct sexos_nvk_heap {
   struct sexos_nvk_mem_port port;
   struct sexos_nvk_chunk *slabs;
   /* Chunks whose unpin the service refused as busy; retried later. */
   struct sexos_nvk_chunk *retired;
   uint64_t pinned_bytes;
};

void sexos_nvk_heap_init(struct sexos_nvk_heap *heap, const struct sexos_nvk_mem_port *port);
/* Frees what can be freed; returns false if the service still holds chunks. */
bool sexos_nvk_heap_finish(struct sexos_nvk_heap *heap);
/* Retries unpins the service refused earlier. */
void sexos_nvk_heap_collect(struct sexos_nvk_heap *heap);

/* `align` is a power of two; alignment above 16 MiB is refused. The caller
 * serializes all heap calls. */
enum sexos_nvk_status sexos_nvk_mem_alloc(struct sexos_nvk_heap *heap, uint64_t size,
                                          uint64_t align, struct sexos_nvk_mem *mem);
void sexos_nvk_mem_free(struct sexos_nvk_heap *heap, struct sexos_nvk_mem *mem);

/* One piece of a bind: `bytes` of the object starting at `mem_offset` live in
 * object handle `*handle` at `*handle_offset`. Returns how many bytes of the
 * request this piece covers (0 if out of range); the caller loops. */
uint64_t sexos_nvk_mem_piece(const struct sexos_nvk_mem *mem, uint64_t mem_offset,
                             uint64_t bytes, uint64_t *handle, uint64_t *handle_offset);

#endif
