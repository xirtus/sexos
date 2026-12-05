// SPDX-License-Identifier: MIT
#include "device_admission.h"
#include <assert.h>

int main(void)
{
    struct sexos_nvk_discovery d = {
        .identity = { .vendor = 0x10de, .device = 0x24dd, .chipset = 0x174 },
        .version = 1, .epoch = 1, .engines = SEXOS_NVK_ENGINE_GRAPHICS |
            SEXOS_NVK_ENGINE_COMPUTE | SEXOS_NVK_ENGINE_COPY | SEXOS_NVK_ENGINE_BIND,
        .sync = SEXOS_NVK_SYNC_TIMELINE, .vram_bytes = 1ull << 30,
        .gart_bytes = 1ull << 30, .va_bytes = 1ull << 40
    };
    assert(sexos_nvk_device_blockers(&d, &sexos_nvk_resource_v1_limits, 4096, 0) ==
        (SEXOS_NVK_TOTAL_LIMIT | SEXOS_NVK_LOCAL_LIMIT | SEXOS_NVK_GART_LIMIT |
         SEXOS_NVK_OBJECT_SIZE_LIMIT | SEXOS_NVK_OBJECT_COUNT_LIMIT |
         SEXOS_NVK_CONTEXT_LIMIT | SEXOS_NVK_OPERATIONS_MISSING));
    struct sexos_nvk_device_limits l = {
        .total_bytes = 248 * 1024, .local_bytes = 168 * 1024, .gart_bytes = 80 * 1024,
        .max_object_bytes = 128 * 1024, .live_objects = 6, .contexts = 3,
        .operations = SEXOS_NVK_CHANNEL_VAS | SEXOS_NVK_CPU_WRITE_MAPPING |
            SEXOS_NVK_QUEUE_EXEC_SYNC | SEXOS_NVK_SPARSE_BIND
    };
    assert(!sexos_nvk_device_blockers(&d, &l, 4096, 0));
    l.total_bytes--;
    assert(sexos_nvk_device_blockers(&d, &l, 4096, 0) == SEXOS_NVK_TOTAL_LIMIT);
    l.total_bytes = 236 * 1024;
    assert(!sexos_nvk_device_blockers(&d, &l, 1024, 0));
    assert(sexos_nvk_device_blockers(&d, &l, 1025, 0) == SEXOS_NVK_TOTAL_LIMIT);
    assert(sexos_nvk_device_blockers(&d, &l, 0, 0) == SEXOS_NVK_BAD_PROFILE);
    assert(sexos_nvk_device_blockers(&d, &l, 4097, 0) == SEXOS_NVK_BAD_PROFILE);
    assert(sexos_nvk_device_blockers(&d, &l, 1, 1) == SEXOS_NVK_BAD_PROFILE);
    d.engines &= ~SEXOS_NVK_ENGINE_BIND;
    assert(sexos_nvk_device_blockers(&d, &l, 1, 0) == SEXOS_NVK_DISCOVERY_MISSING);
    assert(sexos_nvk_device_blockers(0, &l, 1, 0) == SEXOS_NVK_DISCOVERY_MISSING);
    return 0;
}
