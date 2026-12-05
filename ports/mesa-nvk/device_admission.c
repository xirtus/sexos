// SPDX-License-Identifier: MIT
#include "device_admission.h"

const struct sexos_nvk_device_limits sexos_nvk_resource_v1_limits = {
    .total_bytes = 32768, .local_bytes = 32768, .gart_bytes = 32768,
    .max_object_bytes = 32768, .live_objects = 1
};

uint32_t sexos_nvk_device_blockers(const struct sexos_nvk_discovery *discovery,
    const struct sexos_nvk_device_limits *limits, uint32_t init_push_dw,
    int descriptor_cache)
{
    if (!limits || !init_push_dw || init_push_dw > 4096 || descriptor_cache)
        return SEXOS_NVK_BAD_PROFILE;

    const uint64_t page = 4096, tic = 32 * 1024, tsc = 32 * 4096;
    const uint64_t local = page + tic + tsc + page;
    const uint64_t push = (init_push_dw * 4 + page - 1) & ~(page - 1);
    const uint64_t gart = 64 * 1024 + push;
    const uint32_t operations = SEXOS_NVK_CHANNEL_VAS | SEXOS_NVK_CPU_WRITE_MAPPING |
                                SEXOS_NVK_QUEUE_EXEC_SYNC | SEXOS_NVK_SPARSE_BIND;
    uint32_t blocked = 0;
    if (!sexos_nvk_discovery_ready(discovery) || discovery->identity.chipset != 0x174 ||
        !(discovery->engines & SEXOS_NVK_ENGINE_BIND))
        blocked |= SEXOS_NVK_DISCOVERY_MISSING;
    if (limits->total_bytes < local + gart)
        blocked |= SEXOS_NVK_TOTAL_LIMIT;
    if (limits->local_bytes < local)
        blocked |= SEXOS_NVK_LOCAL_LIMIT;
    if (limits->gart_bytes < gart)
        blocked |= SEXOS_NVK_GART_LIMIT;
    if (limits->max_object_bytes < tsc)
        blocked |= SEXOS_NVK_OBJECT_SIZE_LIMIT;
    if (limits->live_objects < 6)
        blocked |= SEXOS_NVK_OBJECT_COUNT_LIMIT;
    if (limits->contexts < 3)
        blocked |= SEXOS_NVK_CONTEXT_LIMIT;
    if ((limits->operations & operations) != operations)
        blocked |= SEXOS_NVK_OPERATIONS_MISSING;
    return blocked;
}
