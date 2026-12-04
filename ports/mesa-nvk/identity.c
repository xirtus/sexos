// SPDX-License-Identifier: MIT
#include "identity.h"

enum sexos_nvk_reply
sexos_nvk_read_identity(uint64_t message_type, uint32_t sender_pd,
                        uint64_t word, struct sexos_nvk_identity *out)
{
    if (message_type != 1 || sender_pd != 53)
        return SEXOS_NVK_UNRELATED;
    if (!word)
        return SEXOS_NVK_UNAVAILABLE;
    if (word >> 57 != 0x4e || !out)
        return SEXOS_NVK_PROTOCOL_ERROR;

    out->device = (uint16_t)word;
    out->vendor = (uint16_t)(word >> 16);
    uint8_t devfn = (uint8_t)(word >> 32);
    out->slot = devfn >> 3;
    out->function = devfn & 7;
    out->bus = (uint8_t)(word >> 40);
    out->chipset = (word >> 48) & 0x1ff;
    return SEXOS_NVK_OBSERVED;
}

enum sexos_nvk_reply
sexos_nvk_read_capability(uint64_t message_type, uint32_t sender_pd,
                          uint64_t selector, uint64_t word, uint64_t *out)
{
    if (message_type != 1 || sender_pd != 53)
        return SEXOS_NVK_UNRELATED;
    if (!word)
        return SEXOS_NVK_UNAVAILABLE;
    if (selector > SEXOS_NVK_CAP_SYNC || (word >> 48) != (0x4b10 | selector) || !out)
        return SEXOS_NVK_PROTOCOL_ERROR;
    *out = word & UINT64_C(0x0000ffffffffffff);
    return SEXOS_NVK_OBSERVED;
}

int
sexos_nvk_discovery_ready(const struct sexos_nvk_discovery *d)
{
    const uint64_t required_engines = SEXOS_NVK_ENGINE_GRAPHICS |
        SEXOS_NVK_ENGINE_COMPUTE | SEXOS_NVK_ENGINE_COPY;
    return d && d->version == SEXOS_NVK_CAPABILITY_VERSION && d->epoch != 0 &&
        d->identity.vendor == 0x10de && d->identity.device != 0 &&
        d->identity.chipset != 0 &&
        (d->engines & required_engines) == required_engines &&
        (d->sync & SEXOS_NVK_SYNC_TIMELINE) != 0 &&
        d->vram_bytes != 0 && d->gart_bytes != 0 &&
        d->va_bytes >= (UINT64_C(1) << 32);
}
