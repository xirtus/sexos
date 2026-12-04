// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_IDENTITY_H
#define SEXOS_NVK_IDENTITY_H

#include <stdint.h>

struct sexos_nvk_identity {
    uint16_t vendor, device, chipset;
    uint8_t bus, slot, function;
};

enum sexos_nvk_reply {
    SEXOS_NVK_UNRELATED, SEXOS_NVK_UNAVAILABLE,
    SEXOS_NVK_PROTOCOL_ERROR, SEXOS_NVK_OBSERVED
};

// Returns the native enqueue status. Await the service reply via the domain's
// inbox dispatcher, serializing inquiries with other PD53 one-word requests.
uint64_t sexos_nvk_request_identity(uint64_t endpoint_slot);

enum sexos_nvk_reply sexos_nvk_read_identity(uint64_t message_type,
    uint32_t sender_pd, uint64_t word, struct sexos_nvk_identity *out);

#endif
