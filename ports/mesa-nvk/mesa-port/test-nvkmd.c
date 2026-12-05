// SPDX-License-Identifier: MIT
#include "nvkmd_sexos.h"
#include "vk_log.h"
#include <assert.h>

static struct sexos_nvk_discovery reply;
static bool authenticated;

int nvk_sexos_read_discovery(struct sexos_nvk_discovery *out)
{
   *out = reply;
   return authenticated;
}

VkResult
__vk_errorf(const void *obj, VkResult error, const char *file, int line,
            const char *format, ...)
{
   (void)obj; (void)file; (void)line; (void)format;
   return error;
}

static void reject(VkResult expected)
{
   struct nvkmd_pdev sentinel;
   struct nvkmd_pdev *pdev = &sentinel;
   assert(nvkmd_sexos_try_create_pdev(NULL, &pdev) == expected);
   assert(pdev == NULL);
}

int main(void)
{
   struct nvkmd_sexos_candidate candidate;
   reply = (struct sexos_nvk_discovery){
      .identity = {0x10de, 0x24dd, 0x174, 1, 0, 0},
      .version = 1, .epoch = 7
   };
   candidate.epoch = UINT64_MAX;
   assert(nvkmd_sexos_query_candidate(&candidate) == VK_ERROR_INITIALIZATION_FAILED);
   assert(!candidate.epoch && !candidate.info.chipset);
   reject(VK_ERROR_INITIALIZATION_FAILED);
   authenticated = true;
   reject(VK_ERROR_INCOMPATIBLE_DRIVER);

   reply.engines = SEXOS_NVK_ENGINE_COPY;
   assert(nvkmd_sexos_query_candidate(&candidate) == VK_SUCCESS);
   assert(candidate.missing & NVK_SEXOS_ENGINES);
   assert(candidate.missing & NVK_SEXOS_MEMORY);
   assert(candidate.missing & NVK_SEXOS_TIMELINE);
   reject(VK_ERROR_INITIALIZATION_FAILED);

   reply.engines |= SEXOS_NVK_ENGINE_GRAPHICS | SEXOS_NVK_ENGINE_COMPUTE;
   reply.vram_bytes = UINT64_C(1) << 30;
   reply.gart_bytes = UINT64_C(1) << 29;
   reply.va_bytes = UINT64_C(1) << 32;
   reply.sync = SEXOS_NVK_SYNC_TIMELINE;
   assert(nvkmd_sexos_query_candidate(&candidate) == VK_SUCCESS);
   assert(candidate.info.chipset == 0x174 && candidate.info.device_id == 0x24dd);
   assert(candidate.info.pci.bus == 1 && candidate.epoch == 7);
   assert(candidate.info.vram_size_B == reply.vram_bytes);
   assert(candidate.gart_bytes == reply.gart_bytes && candidate.va_bytes == reply.va_bytes);
   assert(candidate.missing == (NVK_SEXOS_ENGINE_CLASSES | NVK_SEXOS_GPC_TPC_SM |
                                NVK_SEXOS_MEMORY_LAYOUT | NVK_SEXOS_SYNC_TYPE |
                                NVK_SEXOS_DEVICE_OPS));
   assert(!candidate.info.cls_eng3d && !candidate.info.cls_compute);
   assert(!candidate.info.gpc_count && !candidate.info.tpc_count && !candidate.info.sm);
   reject(VK_ERROR_INITIALIZATION_FAILED);
   reply.identity.chipset = 0;
   reject(VK_ERROR_INITIALIZATION_FAILED);
   return 0;
}
