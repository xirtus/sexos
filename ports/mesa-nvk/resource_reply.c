// SPDX-License-Identifier: MIT
#include "resource.h"

static enum sexos_nvk_resource_result decode(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t expected, uint64_t *out)
{
    if (type != 1 || sender != 53) return SEXOS_NVK_RESOURCE_UNRELATED;
    switch (value) {
    case UINT64_MAX - 1: return SEXOS_NVK_RESOURCE_INVALID;
    case UINT64_MAX - 2: return SEXOS_NVK_RESOURCE_UNAVAILABLE;
    case UINT64_MAX - 3: return SEXOS_NVK_RESOURCE_BUSY;
    case UINT64_MAX - 4: return SEXOS_NVK_RESOURCE_LOST;
    default: break;
    }

    if (out && value == expected) {
        *out = value;
        return SEXOS_NVK_RESOURCE_OK;
    }
    if (!out && expected == 0 && value == 0) return SEXOS_NVK_RESOURCE_OK;
    return SEXOS_NVK_RESOURCE_PROTOCOL_ERROR;
}

enum sexos_nvk_resource_result sexos_nvk_resource_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *alloc_handle)
{
    return decode(type, sender, value, alloc_handle ? UINT64_C(0x100000001) : 0, alloc_handle);
}

enum sexos_nvk_resource_result sexos_nvk_sysmem_alloc_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *alloc_handle)
{
    return decode(type, sender, value, UINT64_C(0x100000002), alloc_handle);
}

enum sexos_nvk_resource_result sexos_nvk_reserve_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *va)
{
    return decode(type, sender, value, UINT64_C(0x02000000), va);
}
