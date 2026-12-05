// SPDX-License-Identifier: MIT
#include "identity.h"
#include <assert.h>

int main(void)
{
    assert(SEXOS_NVK_ENGINE_COPY == 1 && SEXOS_NVK_ENGINE_2D == 2);
    assert(SEXOS_NVK_ENGINE_GRAPHICS == 4 && SEXOS_NVK_ENGINE_M2MF == 8);
    assert(SEXOS_NVK_ENGINE_COMPUTE == 16 && SEXOS_NVK_ENGINE_BIND == 32);
    struct sexos_nvk_identity id = {0};
    uint64_t fixture = UINT64_C(0x9d74010010de24dd);
    assert(sexos_nvk_read_identity(1, 52, fixture, &id) == SEXOS_NVK_UNRELATED);
    assert(sexos_nvk_read_identity(2, 53, fixture, &id) == SEXOS_NVK_UNRELATED);
    assert(sexos_nvk_read_identity(1, 53, UINT64_MAX, &id) == SEXOS_NVK_PROTOCOL_ERROR);
    assert(sexos_nvk_read_identity(1, 53, 0, &id) == SEXOS_NVK_UNAVAILABLE);
    assert(id.chipset == 0);
    assert(sexos_nvk_read_identity(1, 53, fixture, &id) == SEXOS_NVK_OBSERVED);
    assert(id.vendor == 0x10de && id.device == 0x24dd && id.chipset == 0x174);
    assert(id.bus == 1 && id.slot == 0 && id.function == 0);
    fixture |= UINT64_C(0xab) << 32;
    assert(sexos_nvk_read_identity(1, 53, fixture, &id) == SEXOS_NVK_OBSERVED);
    assert(id.slot == 21 && id.function == 3);

    uint64_t cap = UINT64_MAX;
    assert(sexos_nvk_read_capability(1, 52, 0, UINT64_C(0x4b10000000000007), &cap) == SEXOS_NVK_UNRELATED);
    assert(sexos_nvk_read_capability(1, 53, 0, 0, &cap) == SEXOS_NVK_UNAVAILABLE);
    assert(sexos_nvk_read_capability(1, 53, 0, UINT64_MAX, &cap) == SEXOS_NVK_PROTOCOL_ERROR);
    assert(sexos_nvk_read_capability(1, 53, 0, UINT64_C(0x4b20000000000007), &cap) == SEXOS_NVK_PROTOCOL_ERROR);
    assert(sexos_nvk_read_capability(1, 53, 1, UINT64_C(0x4b10000000000007), &cap) == SEXOS_NVK_PROTOCOL_ERROR);
    assert(sexos_nvk_read_capability(1, 53, 0, UINT64_C(0x4b10000000000007), &cap) == SEXOS_NVK_OBSERVED);
    assert(cap == 7);
    assert(sexos_nvk_read_capability(1, 53, 1, UINT64_C(0x4b11000000000000), &cap) == SEXOS_NVK_OBSERVED);
    assert(cap == 0);

    struct sexos_nvk_discovery discovery = {0};
    discovery.identity = id;
    discovery.version = 1;
    discovery.epoch = 7;
    discovery.engines = SEXOS_NVK_ENGINE_GRAPHICS | SEXOS_NVK_ENGINE_COMPUTE |
                        SEXOS_NVK_ENGINE_COPY;
    discovery.vram_bytes = UINT64_C(1) << 30;
    discovery.gart_bytes = UINT64_C(1) << 28;
    discovery.va_bytes = UINT64_C(1) << 40;
    discovery.sync = SEXOS_NVK_SYNC_TIMELINE;
    assert(sexos_nvk_discovery_ready(&discovery));
    discovery.sync = 0;
    assert(!sexos_nvk_discovery_ready(&discovery));
    discovery.sync = SEXOS_NVK_SYNC_TIMELINE;
    discovery.gart_bytes = 0;
    assert(!sexos_nvk_discovery_ready(&discovery));
    discovery.gart_bytes = UINT64_C(1) << 28;
    discovery.epoch = 0;
    assert(!sexos_nvk_discovery_ready(&discovery));
}
