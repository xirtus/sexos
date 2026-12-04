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
