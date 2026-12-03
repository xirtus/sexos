/* SPDX-License-Identifier: MIT */
/* Compare one host QMD against the pinned Mesa 25.0.3 NAK encoder. */
#include "nv_device_info.h"
#include "util/macros.h"
/* GCC 15 reports padding in Mesa's deliberately fixed NAK union. Mesa
 * itself builds the library with this layout; keep the same enum ABI. */
#undef PRAGMA_DIAGNOSTIC_ERROR
#define PRAGMA_DIAGNOSTIC_ERROR(X)
#include "nak.h"

#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef void (*fill_qmd_fn)(const struct nv_device_info *,
                            const struct nak_shader_info *,
                            const struct nak_qmd_info *, void *, size_t);

int main(int argc, char **argv) {
   if (argc != 3) {
      fprintf(stderr, "usage: %s ICD OUTPUT\n", argv[0]);
      return 2;
   }
   void *icd = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
   if (!icd) {
      fprintf(stderr, "dlopen: %s\n", dlerror());
      return 1;
   }
   fill_qmd_fn fill = (fill_qmd_fn)dlsym(icd, "nak_fill_qmd");
   if (!fill) {
      fprintf(stderr, "nak_fill_qmd absent: %s\n", dlerror());
      return 1;
   }
   const struct nv_device_info dev = {
      .type = NV_DEVICE_TYPE_DIS,
      .device_id = 0x24dd,
      .chipset = 0x174,
      .sm = 86,
      .cls_compute = 0xc7c0,
   };
   const struct nak_shader_info shader = {
      .stage = MESA_SHADER_COMPUTE,
      .sm = 86,
      .num_gprs = 24,
      .num_control_barriers = 1,
      .slm_size = 0,
      .crs_size = 0,
      .cs = { .local_size = {64, 2, 1}, .smem_size = 5000 },
   };
   const struct nak_qmd_info info = {
      .addr = 0x200001000ULL,
      .smem_size = 5000,
      .smem_max = 48 * 1024,
      .global_size = {100, 3, 1},
      .num_cbufs = 1,
      .cbufs = {{ .index = 0, .size = 0x280, .addr = 0x200002000ULL }},
   };
   uint32_t qmd[64] = {0};
   fill(&dev, &shader, &info, qmd, sizeof(qmd));
   FILE *out = fopen(argv[2], "wb");
   if (!out || fwrite(qmd, sizeof(qmd), 1, out) != 1 || fclose(out) != 0) {
      perror("write QMD");
      return 1;
   }
   dlclose(icd);
   return 0;
}
