// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_IDENTITY_H
#define SEXOS_NVK_IDENTITY_H

#include <stdint.h>

struct sexos_nvk_identity {
    uint16_t vendor, device, chipset;
    uint8_t bus, slot, function;
};

#define SEXOS_NVK_CAPABILITY_VERSION UINT64_C(1)
#define SEXOS_NVK_CAP_SERVICE_EPOCH UINT64_C(0)
#define SEXOS_NVK_CAP_ENGINES UINT64_C(1)
#define SEXOS_NVK_CAP_VRAM_BYTES UINT64_C(2)
#define SEXOS_NVK_CAP_GART_BYTES UINT64_C(3)
#define SEXOS_NVK_CAP_VA_BYTES UINT64_C(4)
#define SEXOS_NVK_CAP_SYNC UINT64_C(5)
/* Match Mesa nvkmd_nouveau's engine mask ordering. */
#define SEXOS_NVK_ENGINE_COPY UINT64_C(1)
#define SEXOS_NVK_ENGINE_2D UINT64_C(2)
#define SEXOS_NVK_ENGINE_GRAPHICS UINT64_C(4)
#define SEXOS_NVK_ENGINE_M2MF UINT64_C(8)
#define SEXOS_NVK_ENGINE_COMPUTE UINT64_C(16)
#define SEXOS_NVK_ENGINE_BIND UINT64_C(32)
#define SEXOS_NVK_SYNC_TIMELINE UINT64_C(1)

struct sexos_nvk_discovery {
    struct sexos_nvk_identity identity;
    uint64_t version, epoch, engines, vram_bytes, gart_bytes, va_bytes, sync;
};

enum sexos_nvk_reply {
    SEXOS_NVK_UNRELATED, SEXOS_NVK_UNAVAILABLE,
    SEXOS_NVK_PROTOCOL_ERROR, SEXOS_NVK_OBSERVED
};

// Returns the native enqueue status. Await the service reply via the domain's
// inbox dispatcher, serializing inquiries with other PD53 one-word requests.
uint64_t sexos_nvk_request_identity(uint64_t endpoint_slot);
uint64_t sexos_nvk_request_capability(uint64_t endpoint_slot, uint64_t selector);

enum sexos_nvk_reply sexos_nvk_read_identity(uint64_t message_type,
    uint32_t sender_pd, uint64_t word, struct sexos_nvk_identity *out);
enum sexos_nvk_reply sexos_nvk_read_capability(uint64_t message_type,
    uint32_t sender_pd, uint64_t selector, uint64_t word, uint64_t *out);

// Eligibility prerequisite for Mesa instance enumeration; not a device test.
int sexos_nvk_discovery_ready(const struct sexos_nvk_discovery *discovery);

#endif
