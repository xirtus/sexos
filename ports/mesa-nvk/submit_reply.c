// SPDX-License-Identifier: MIT
#include "submit.h"

enum sexos_nvk_fixture_result sexos_nvk_fixture_reply(
    uint64_t type, uint32_t sender, uint64_t value,
    enum sexos_nvk_fixture_reply_kind kind, uint64_t *context)
{
    if (type != 1 || sender != 53) return SEXOS_NVK_FIXTURE_UNRELATED;
    switch (value) {
    case UINT64_MAX - 1: return SEXOS_NVK_FIXTURE_INVALID;
    case UINT64_MAX - 2: return SEXOS_NVK_FIXTURE_UNAVAILABLE;
    case UINT64_MAX - 3: return SEXOS_NVK_FIXTURE_BUSY;
    case UINT64_MAX - 4: return SEXOS_NVK_FIXTURE_LOST;
    default: break;
    }

    switch (kind) {
    case SEXOS_NVK_FIXTURE_CREATE:
        if (context && value >> 48 == 0x4e53 && (value & UINT64_C(0xffffffffffff))) {
            *context = value;
            return SEXOS_NVK_FIXTURE_CONTEXT;
        }
        break;
    case SEXOS_NVK_FIXTURE_DISPATCH:
        if (value == 1) return SEXOS_NVK_FIXTURE_ACCEPTED;
        break;
    case SEXOS_NVK_FIXTURE_POLL:
        if (value == 0) return SEXOS_NVK_FIXTURE_PENDING;
        if (value == 1) return SEXOS_NVK_FIXTURE_COMPLETE;
        break;
    }
    return SEXOS_NVK_FIXTURE_PROTOCOL_ERROR;
}
