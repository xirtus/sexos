// SPDX-License-Identifier: MIT
#include "nvkmd_sexos.h"
#include "vk_log.h"
#include <inttypes.h>

/* A v1 identity/capability response carries no class IDs or topology.
 * Bind alignment, BAR size and PCI revision/domain are absent as well.
 * The timeline bit is distinct from an implemented Mesa vk_sync_type. */
static unsigned nvk_sexos_missing_v1(const struct sexos_nvk_discovery *d)
{
    unsigned missing = NVK_SEXOS_ENGINE_CLASSES | NVK_SEXOS_GPC_TPC_SM |
        NVK_SEXOS_MEMORY_LAYOUT | NVK_SEXOS_SYNC_TYPE | NVK_SEXOS_DEVICE_OPS;
    if (d->version != SEXOS_NVK_CAPABILITY_VERSION || !d->epoch ||
        d->identity.vendor != 0x10de || !d->identity.device || !d->identity.chipset)
        missing |= NVK_SEXOS_IDENTITY;
    const uint64_t required = SEXOS_NVK_ENGINE_COPY | SEXOS_NVK_ENGINE_GRAPHICS |
                              SEXOS_NVK_ENGINE_COMPUTE;
    if ((d->engines & required) != required)
        missing |= NVK_SEXOS_ENGINES;
    if (!d->vram_bytes || !d->gart_bytes || d->va_bytes < (UINT64_C(1) << 32))
        missing |= NVK_SEXOS_MEMORY;
    if (!(d->sync & SEXOS_NVK_SYNC_TIMELINE))
        missing |= NVK_SEXOS_TIMELINE;
    return missing;
}

VkResult
nvkmd_sexos_query_candidate(struct nvkmd_sexos_candidate *candidate)
{
   struct sexos_nvk_discovery d;
   *candidate = (struct nvkmd_sexos_candidate){0};
   if (!nvk_sexos_read_discovery(&d))
      return VK_ERROR_INITIALIZATION_FAILED;

   candidate->missing = nvk_sexos_missing_v1(&d);
   if (candidate->missing & NVK_SEXOS_IDENTITY)
      return VK_ERROR_INITIALIZATION_FAILED;

   candidate->info.device_id = d.identity.device;
   candidate->info.chipset = d.identity.chipset;
   candidate->info.pci.bus = d.identity.bus;
   candidate->info.pci.dev = d.identity.slot;
   candidate->info.pci.func = d.identity.function;
   candidate->info.vram_size_B = d.vram_bytes;
   candidate->epoch = d.epoch;
   candidate->engines = d.engines;
   candidate->gart_bytes = d.gart_bytes;
   candidate->va_bytes = d.va_bytes;
   candidate->sync = d.sync;

   /* Authenticated, stable identity with an explicitly closed service gate. */
   if (!(d.engines | d.vram_bytes | d.gart_bytes | d.va_bytes | d.sync))
      return VK_ERROR_INCOMPATIBLE_DRIVER;
   return VK_SUCCESS;
}

VkResult
nvkmd_sexos_try_create_pdev(struct vk_object_base *log_obj,
                            struct nvkmd_pdev **pdev_out)
{
   *pdev_out = NULL;
   struct nvkmd_sexos_candidate candidate;
   VkResult result = nvkmd_sexos_query_candidate(&candidate);
   if (result != VK_SUCCESS)
      return result;

   /* The current protocol cannot initialize a complete nvkmd_pdev. Keep
    * partial announcements retryable; publish no ops, sync types or queues. */
   return vk_errorf(log_obj, VK_ERROR_INITIALIZATION_FAILED,
                    "PD53 chipset 0x%x epoch %" PRIu64
                    " cannot create a physical device (missing mask 0x%x)",
                    candidate.info.chipset, candidate.epoch, candidate.missing);
}
