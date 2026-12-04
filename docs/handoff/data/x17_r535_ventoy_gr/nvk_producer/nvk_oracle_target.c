/* SPDX-License-Identifier: MIT */
/* Optional CPU witness for the one 4x4 optimal-tiled R535/NVK target. */
#include "nvk_oracle_capture.h"
#include "nvkmd/nouveau/nvkmd_nouveau.h"
#include "nouveau_bo.h"
#include "nouveau_device.h"

#include <errno.h>
#include <pthread.h>
#include <sys/mman.h>

#define TARGET_RAW_BYTES 4096u

static pthread_mutex_t target_lock = PTHREAD_MUTEX_INITIALIZER;
static struct nvkmd_mem *target_mem;
static uint64_t target_va;
static uint64_t target_offset;

static void
target_snapshot(struct nvkmd_mem *mem, uint64_t va, uint64_t offset,
                uint64_t phase)
{
   struct nouveau_ws_bo *bo = nvkmd_nouveau_mem(mem)->bo;
   if (offset > bo->size || bo->size - offset < TARGET_RAW_BYTES ||
       bo->map_handle == 0) {
      NVK_ORACLE(TARGET_RAW_UNAVAILABLE, NULL, 0, va, phase, bo->handle,
                 offset, bo->size, 0);
      return;
   }
   /* The original non-mappable local allocation and GPU command stream are
    * unchanged. Nouveau may decline this observational read-only CPU map. */
   void *map = mmap(NULL, bo->size, PROT_READ, MAP_SHARED,
                    bo->dev->fd, bo->map_handle);
   if (map == MAP_FAILED) {
      const int reason = errno;
      NVK_ORACLE(TARGET_RAW_UNAVAILABLE, NULL, 0, va, phase, bo->handle,
                 offset, bo->size, reason);
      return;
   }
   NVK_ORACLE(TARGET_RAW, (const char *)map + offset, TARGET_RAW_BYTES,
              va, phase, bo->handle, offset, bo->size);
   if (munmap(map, bo->size) != 0)
      NVK_ORACLE(TARGET_RAW_UNAVAILABLE, NULL, 0, va, phase, bo->handle,
                 offset, bo->size, errno);
}

void
nvk_oracle_target_bind(struct nvkmd_mem *mem, uint64_t va, uint64_t offset)
{
   struct nouveau_ws_bo *bo = nvkmd_nouveau_mem(mem)->bo;
   if (!NVK_ORACLE(TARGET_OWNER, NULL, 0, va, bo->handle, offset,
                   bo->size, bo->flags, bo->map_handle))
      return;
   pthread_mutex_lock(&target_lock);
   if (target_mem != NULL) {
      pthread_mutex_unlock(&target_lock);
      NVK_ORACLE(TARGET_RAW_UNAVAILABLE, NULL, 0, va, 0, bo->handle,
                 offset, bo->size, 0);
      return;
   }
   target_mem = mem;
   target_va = va;
   target_offset = offset;
   pthread_mutex_unlock(&target_lock);
   target_snapshot(mem, va, offset, 0);
}

void
nvk_oracle_target_retire(struct nvkmd_mem *mem)
{
   pthread_mutex_lock(&target_lock);
   if (target_mem != mem) {
      pthread_mutex_unlock(&target_lock);
      return;
   }
   const uint64_t va = target_va, offset = target_offset;
   target_mem = NULL;
   pthread_mutex_unlock(&target_lock);
   target_snapshot(mem, va, offset, 1);
}
