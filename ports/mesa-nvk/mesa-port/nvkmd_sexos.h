// SPDX-License-Identifier: MIT
#ifndef NVKMD_SEXOS_H
#define NVKMD_SEXOS_H

#include "nvkmd/nvkmd.h"
#include "sexos-enumerate.h"

enum nvk_sexos_missing {
    NVK_SEXOS_IDENTITY = 1u << 0,
    NVK_SEXOS_ENGINES = 1u << 1,
    NVK_SEXOS_MEMORY = 1u << 2,
    NVK_SEXOS_TIMELINE = 1u << 3,
    NVK_SEXOS_ENGINE_CLASSES = 1u << 4,
    NVK_SEXOS_GPC_TPC_SM = 1u << 5,
    NVK_SEXOS_MEMORY_LAYOUT = 1u << 6,
    NVK_SEXOS_SYNC_TYPE = 1u << 7,
    NVK_SEXOS_DEVICE_OPS = 1u << 8
};

struct nvkmd_sexos_candidate {
   struct nv_device_info info;
   uint64_t epoch, engines, gart_bytes, va_bytes, sync;
   unsigned missing;
};

/* Internal, unpublishable staging data. Only fields supplied by PD53 v1
 * are populated. A zero in an absent field is not a hardware value. */
VkResult nvkmd_sexos_query_candidate(struct nvkmd_sexos_candidate *candidate);
VkResult nvkmd_sexos_try_create_pdev(struct vk_object_base *log_obj,
                                     struct nvkmd_pdev **pdev_out);
#endif
