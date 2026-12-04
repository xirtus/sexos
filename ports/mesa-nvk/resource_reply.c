// SPDX-License-Identifier: MIT
#include "resource.h"

enum sexos_nvk_resource_result sexos_nvk_resource_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *alloc_handle)
{
    if (type != 1 || sender != 53) return SEXOS_NVK_RESOURCE_UNRELATED;
    switch (value) {
    case UINT64_MAX - 1: return SEXOS_NVK_RESOURCE_INVALID;
    case UINT64_MAX - 2: return SEXOS_NVK_RESOURCE_UNAVAILABLE;
    case UINT64_MAX - 3: return SEXOS_NVK_RESOURCE_BUSY;
    case UINT64_MAX - 4: return SEXOS_NVK_RESOURCE_LOST;
    default: break;
    }

    if (alloc_handle && value == UINT64_C(0x100000001)) {
        *alloc_handle = value;
        return SEXOS_NVK_RESOURCE_OK;
    }
    if (!alloc_handle && value == 0) return SEXOS_NVK_RESOURCE_OK;
    return SEXOS_NVK_RESOURCE_PROTOCOL_ERROR;
}

enum sexos_nvk_resource_result sexos_nvk_reserve_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *va)
{
    if (type != 1 || sender != 53) return SEXOS_NVK_RESOURCE_UNRELATED;
    if (va && value == UINT64_C(0x02000000)) {
        *va = value;
        return SEXOS_NVK_RESOURCE_OK;
    }
    if (value >= UINT64_MAX - 4)
        return sexos_nvk_resource_reply(type, sender, value, 0);
    return SEXOS_NVK_RESOURCE_PROTOCOL_ERROR;
}
