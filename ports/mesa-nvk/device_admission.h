// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_DEVICE_ADMISSION_H
#define SEXOS_NVK_DEVICE_ADMISSION_H
#include "identity.h"

/* Pinned 25.0.3 GA104 default queue family, 4 KiB backing granularity.
 * The capacities are simultaneously available to this device after the
 * service's own ring, VM and context reservations. */
struct sexos_nvk_device_limits {
    uint64_t total_bytes, local_bytes, gart_bytes, max_object_bytes;
    uint32_t live_objects, contexts, operations;
};

enum sexos_nvk_device_operation {
    SEXOS_NVK_CHANNEL_VAS = 1, SEXOS_NVK_CPU_WRITE_MAPPING = 2,
    SEXOS_NVK_QUEUE_EXEC_SYNC = 4, SEXOS_NVK_SPARSE_BIND = 8
};

enum sexos_nvk_device_blocker {
    SEXOS_NVK_BAD_PROFILE = 1, SEXOS_NVK_DISCOVERY_MISSING = 2,
    SEXOS_NVK_TOTAL_LIMIT = 4, SEXOS_NVK_LOCAL_LIMIT = 8,
    SEXOS_NVK_GART_LIMIT = 16, SEXOS_NVK_OBJECT_SIZE_LIMIT = 32,
    SEXOS_NVK_OBJECT_COUNT_LIMIT = 64, SEXOS_NVK_CONTEXT_LIMIT = 128,
    SEXOS_NVK_OPERATIONS_MISSING = 256
};

/* Query v1 does not advertise the limits needed for device admission.
 * Use this conservative profile with that transport. */
extern const struct sexos_nvk_device_limits sexos_nvk_resource_v1_limits;

/* init_push_dw is the actual emitted count, or 4096 for the source bound.
 * descriptor_cache means descriptorBuffer or debug force-edb-bview. That
 * dynamic profile is unbudgeted. Zero blockers only fits this startup model. */
uint32_t sexos_nvk_device_blockers(const struct sexos_nvk_discovery *discovery,
    const struct sexos_nvk_device_limits *limits, uint32_t init_push_dw,
    int descriptor_cache);
#endif
