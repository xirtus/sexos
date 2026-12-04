// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
#include "mme_builder.h"
#include "mme_sim.h"
#include "nv_push_cl9097.h"
#include "clc797.h"
#include "clc597.h"
#include "drf.h"
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>

#define NVK_MAX_VIEWPORTS 16
/* The draw fields are the first four u32 values in the root descriptor.
 * Only their offsets are inputs to the two NVK builders below. */
typedef struct {
   struct {
      uint32_t base_vertex;
      uint32_t base_instance;
      uint32_t draw_index;
      uint32_t view_index;
   } draw;
} root_prefix;
#define nvk_root_descriptor_offset(member) offsetof(root_prefix, member)

#include "nvk_mme_extract.h"

static unsigned position;
static const uint32_t *parameters;
static unsigned parameter_count;

static uint32_t load(void *unused)
{
   assert(position < parameter_count);
   return parameters[position++];
}

static uint32_t state(void *unused, uint16_t addr)
{
   switch (addr) {
   case NVK_SET_MME_SCRATCH(DRAW_BEGIN):
      return NV9097_BEGIN_OP_TRIANGLES;
   case NVK_SET_MME_SCRATCH(VIEW_MASK):
   case NVK_SET_MME_SCRATCH(CB0_FIRST_VERTEX):
   case NVK_SET_MME_SCRATCH(CB0_DRAW_INDEX):
   case NVK_SET_MME_SCRATCH(CB0_VIEW_INDEX):
   case NV9097_SET_GLOBAL_BASE_INSTANCE_INDEX:
      return 0;
   default:
      abort();
   }
}

static void emit(void *unused, uint16_t addr, uint32_t data)
{
   printf("method %04x %08x\n", addr, data);
}

static void run(void (*build)(struct mme_builder *), int id, const uint32_t *args, unsigned argc)
{
   struct nv_device_info dev = {.cls_eng3d = AMPERE_B};
   struct mme_builder b;
   size_t size;
   mme_builder_init(&b, &dev);
   build(&b);
   uint32_t *words = mme_builder_finish(&b, &size);
   assert(words && size % 12 == 0);
   printf("macro %d\n", id);
   for (unsigned i = 0; i < argc; i++)
      printf("argument %08x\n", args[i]);
   for (size_t i = 0; i < size / sizeof(*words); i++)
      printf("word %08x\n", words[i]);
   parameters = args;
   parameter_count = argc;
   position = 0;
   const struct mme_sim_state_ops ops = {.load = load, .state = state, .mthd = emit};
   mme_sim_core(&dev, size, words, &ops, NULL);
   assert(position == parameter_count);
   free(words);
}

int main(void)
{
   run(nvk_mme_clear, NVK_MME_CLEAR, (uint32_t[]){0x3c, 1}, 2);
   run(nvk_mme_draw, NVK_MME_DRAW, (uint32_t[]){0, 3, 1, 0, 0}, 5);
}
