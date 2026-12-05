// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_BOUND_MEMORY_H
#define SEXOS_NVK_BOUND_MEMORY_H
#include "resource.h"

enum sexos_nvk_placement { SEXOS_NVK_VRAM, SEXOS_NVK_COHERENT_SYSTEM };
enum sexos_nvk_memory_step {
    SEXOS_NVK_MEMORY_EMPTY, SEXOS_NVK_MEMORY_ALLOC, SEXOS_NVK_MEMORY_RESERVE,
    SEXOS_NVK_MEMORY_BIND, SEXOS_NVK_MEMORY_BOUND, SEXOS_NVK_MEMORY_UNBIND,
    SEXOS_NVK_MEMORY_RELEASE, SEXOS_NVK_MEMORY_FREE, SEXOS_NVK_MEMORY_RETIRED,
    SEXOS_NVK_MEMORY_FAILED, SEXOS_NVK_MEMORY_QUARANTINED
};

/* Zero-initialize. Serialize all endpoint traffic per PD, from the owning
 * task. Use va only while BOUND. Keep the state alive across timeouts. */
struct sexos_nvk_bound_memory {
    enum sexos_nvk_memory_step step;
    enum sexos_nvk_placement placement;
    enum sexos_nvk_resource_result failure, cleanup_failure;
    uint64_t slot, size, handle, va;
    int awaiting;
};

int sexos_nvk_memory_begin(struct sexos_nvk_bound_memory *mem, uint64_t slot,
    enum sexos_nvk_placement placement, uint64_t bytes, uint64_t alignment);
int sexos_nvk_memory_destroy(struct sexos_nvk_bound_memory *mem);
/* Returns 1 if a send was attempted. Nonzero enqueue status permits retry. */
int sexos_nvk_memory_enqueue(struct sexos_nvk_bound_memory *mem, uint64_t *status);
/* Returns 1 if the reply belongs to the pending operation. */
int sexos_nvk_memory_receive(struct sexos_nvk_bound_memory *mem,
    uint64_t type, uint32_t sender, uint64_t word);
#endif
