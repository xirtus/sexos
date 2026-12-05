// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_MEMORY_POOL_H
#define SEXOS_NVK_MEMORY_POOL_H
#include "memory_object.h"

#define SEXOS_NVK_POOL_PAGES 8
struct sexos_nvk_memory_pool {
    uint64_t serial;
    uint64_t generation[SEXOS_NVK_POOL_PAGES];
    uint8_t count[SEXOS_NVK_POOL_PAGES], used, open;
};

struct sexos_nvk_slice {
    struct sexos_nvk_dispatcher *device;
    uint64_t generation;
    uint8_t first;
};

/* Transfer exclusive ownership of a fresh, bound backing to the pool. */
int sexos_nvk_pool_open(struct sexos_nvk_dispatcher *d, uint32_t task);
int sexos_nvk_pool_alloc(struct sexos_nvk_dispatcher *d, uint32_t task,
    uint64_t bytes, uint64_t alignment, struct sexos_nvk_slice *out);
int sexos_nvk_slice_binding(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_slice slice, struct sexos_nvk_private_binding *out);
/* Free only once all users have finished, including any device work. */
int sexos_nvk_slice_free(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_slice slice);
int sexos_nvk_pool_close(struct sexos_nvk_dispatcher *d, uint32_t task);
#endif
