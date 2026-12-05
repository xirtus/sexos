/* SPDX-License-Identifier: MIT */
/* Appended as an include to Mesa 25.0.3 nvk_shader.c by build.sh. */
#include "nvk_entrypoints.h"
#include "vk_alloc.h"
#include "vk_instance.h"
#include "clc7c0.h"

static bool
fixture_write_blob(const char *path, const void *bytes, size_t size)
{
   FILE *file = fopen(path, "wb");
   if (file == NULL)
      return false;
   bool written = fwrite(bytes, 1, size, file) == size;
   return fclose(file) == 0 && written;
}

static bool
fixture_write_dispatch_oracle(struct nvk_device *dev, const struct nvk_shader *shader,
                              const struct nvk_descriptor_set_layout *set_layout,
                              const char *qmd_path, const char *root_path,
                              const char *set_path)
{
   /* Synthetic, disjoint test VAs. No allocation or GPU access occurs here. */
   const uint64_t program_va = 0x600000;
   const uint64_t root_va = 0x601000;
   const uint64_t set_va = 0x601800;
   const uint64_t storage_va = 0x604000;
   const uint32_t storage_size = 4096;
   const struct nv_device_info *info = &nvk_device_physical(dev)->info;
   const uint32_t alignment = nvk_min_cbuf_alignment(info);

   /* Match nvk_CmdDispatchBase and nvk_cmd_buffer_get_cbuf_addr. */
   struct nvk_root_descriptor_table root;
   memset(&root, 0, sizeof(root));
   root.cs.group_count[0] = 1;
   root.cs.group_count[1] = 1;
   root.cs.group_count[2] = 1;
   root.sets[0] = (struct nvk_buffer_address) {
      .base_addr = set_va,
      .size = set_layout->non_variable_descriptor_buffer_size,
   };

   /* vkGetDescriptorEXT and an ordinary SSBO write use the same ssbo_desc
    * helper. Keep the descriptor set's CBUF-alignment padding zero.
    */
   const VkDescriptorAddressInfoEXT storage_address = {
      .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_ADDRESS_INFO_EXT,
      .address = storage_va,
      .range = storage_size,
   };
   const VkDescriptorGetInfoEXT descriptor = {
      .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_GET_INFO_EXT,
      .type = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
      .data.pStorageBuffer = &storage_address,
   };
   uint8_t set[64] = {0};
   if (alignment != sizeof(set) || set_layout->binding[0].offset != 0 ||
       root.sets[0].size != sizeof(union nvk_buffer_descriptor) ||
       shader->cbuf_map.cbuf_count != 2 ||
       shader->cbuf_map.cbufs[0].type != NVK_CBUF_TYPE_ROOT_DESC ||
       shader->cbuf_map.cbufs[1].type != NVK_CBUF_TYPE_DESC_SET ||
       shader->cbuf_map.cbufs[1].desc_set != 0)
      return false;
   nvk_GetDescriptorEXT(nvk_device_to_handle(dev), &descriptor,
                        root.sets[0].size, set);

   /* Use the same QMD inputs and alignment rules as nvk_cmd_upload_qmd. */
   const struct nak_qmd_info qmd_info = {
      .addr = program_va,
      .smem_size = shader->info.cs.smem_size,
      .smem_max = NVK_MAX_SHARED_SIZE,
      .global_size = { 1, 1, 1 },
      .num_cbufs = 2,
      .cbufs = {
         { .index = 0, .addr = root_va, .size = align(sizeof(root), alignment) },
         { .index = 1, .addr = set_va, .size = align(root.sets[0].size, alignment) },
      },
   };
   uint32_t qmd[64];
   nak_fill_qmd(info, &shader->info, &qmd_info, qmd, sizeof(qmd));
   return fixture_write_blob(qmd_path, qmd, sizeof(qmd)) &&
          fixture_write_blob(root_path, &root, sizeof(root)) &&
          fixture_write_blob(set_path, set, sizeof(set));
}

__attribute__((visibility("default"))) int
sexos_export_ga104_add_one(const char *input, const char *code_path,
                           const char *header_path, const char *asm_path,
                           const char *qmd_path, const char *root_path,
                           const char *set_path);

int
sexos_export_ga104_add_one(const char *input, const char *code_path,
                           const char *header_path, const char *asm_path,
                           const char *qmd_path, const char *root_path,
                           const char *set_path)
{
   uint32_t code[720 / sizeof(uint32_t)];
   FILE *source = fopen(input, "rb");
   if (source == NULL)
      return 1;
   bool read_input = fread(code, sizeof(code), 1, source) == 1 &&
                     fgetc(source) == EOF && !ferror(source);
   fclose(source);
   if (!read_input || code[0] != 0x07230203)
      return 1;

   /* GA104 (chipset 0x174) follows winsys/nouveau_device.c sm_for_chipset.
    * These objects supply compiler inputs only. No DRM device is opened.
    */
   struct vk_instance instance = {
      .app_info.api_version = VK_API_VERSION_1_1,
   };
   struct nvk_physical_device pdev = {
      .vk.instance = &instance,
      .info = {
         .chipset = 0x174,
         .sm = 86,
         .cls_eng3d = AMPERE_B,
         .cls_compute = AMPERE_COMPUTE_B,
      },
   };
   struct nvk_device dev = {
      .vk = {
         .physical = &pdev.vk,
         .alloc = *vk_default_allocator(),
      },
   };
   vk_object_base_init(&dev.vk, &dev.vk.base, VK_OBJECT_TYPE_DEVICE);
   glsl_type_singleton_init_or_ref();
   pdev.nak = nak_compiler_create(&pdev.info);

   /* Mirror compute_add_one.c: one ordinary SSBO and no enabled features. */
   const VkDescriptorSetLayoutBinding binding = {
      .binding = 0,
      .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
      .descriptorCount = 1,
      .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
   };
   const VkDescriptorSetLayoutCreateInfo layout_info = {
      .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
      .bindingCount = 1,
      .pBindings = &binding,
   };
   VkDescriptorSetLayout layout_handle = VK_NULL_HANDLE;
   if (nvk_CreateDescriptorSetLayout(nvk_device_to_handle(&dev), &layout_info,
                                    NULL, &layout_handle) != VK_SUCCESS)
      return 1;
   VK_FROM_HANDLE(vk_descriptor_set_layout, layout, layout_handle);
   const struct nvk_descriptor_set_layout *nvk_layout =
      vk_to_nvk_descriptor_set_layout(layout);

   const VkShaderModuleCreateInfo module_info = {
      .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
      .codeSize = sizeof(code),
      .pCode = code,
   };
   const VkPipelineShaderStageCreateInfo stage_info = {
      .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
      .pNext = &module_info,
      .stage = VK_SHADER_STAGE_COMPUTE_BIT,
      .pName = "main",
   };
   struct vk_pipeline_robustness_state robustness = {0};
   vk_pipeline_robustness_state_fill(&dev.vk, &robustness, NULL, stage_info.pNext);
   const struct spirv_to_nir_options spirv_options =
      nvk_get_spirv_options(&pdev.vk, MESA_SHADER_COMPUTE, &robustness);
   const nir_shader_compiler_options *nir_options =
      nvk_get_nir_options(&pdev.vk, MESA_SHADER_COMPUTE, &robustness);

   nir_shader *nir = NULL;
   if (vk_pipeline_shader_stage_to_nir(&dev.vk, 0, &stage_info,
                                      &spirv_options, nir_options,
                                      NULL, &nir) != VK_SUCCESS)
      return 1;

   struct nvk_shader shader = {0};
   struct nvk_shader captured = {0};
   const VkShaderCreateFlagsEXT flags =
      VK_SHADER_CREATE_CAPTURE_INTERNAL_REPRESENTATIONS_BIT_MESA;
   nvk_preprocess_nir(&pdev.vk, nir);
   nvk_lower_nir(&dev, nir, 0, &robustness, false, 1, &layout, &shader.cbuf_map);
   nir_shader *capture_nir = nir_shader_clone(NULL, nir);
   VkResult result = nvk_compile_nir(&dev, nir, 0, &robustness, NULL, &shader);
   ralloc_free(nir);
   if (result != VK_SUCCESS || shader.nak == NULL || shader.info.sm != 86 ||
       shader.data_size != 0)
      return 1;

   result = nvk_compile_nir(&dev, capture_nir, flags, &robustness, NULL, &captured);
   ralloc_free(capture_nir);
   if (result != VK_SUCCESS || captured.nak == NULL ||
       captured.nak->asm_str == NULL || captured.code_size != shader.code_size ||
       memcmp(captured.code_ptr, shader.code_ptr, shader.code_size) != 0)
      return 1;

   const struct nak_shader_info *info = &shader.info;
   if (!fixture_write_blob(code_path, shader.code_ptr, shader.code_size) ||
       !fixture_write_blob(header_path, info->hdr, sizeof(info->hdr)) ||
       !fixture_write_blob(asm_path, captured.nak->asm_str,
                           strlen(captured.nak->asm_str)) ||
       !fixture_write_dispatch_oracle(&dev, &shader, nvk_layout,
                                      qmd_path, root_path, set_path))
      return 1;

   printf("{\n"
          "  \"sm\": %u,\n"
          "  \"code_size\": %u,\n"
          "  \"num_instrs\": %u,\n"
          "  \"num_gprs\": %u,\n"
          "  \"num_control_barriers\": %u,\n"
          "  \"slm_size_bytes_per_lane\": %u,\n"
          "  \"crs_size_bytes_per_warp\": %u,\n"
          "  \"local_size\": [%u, %u, %u],\n"
          "  \"smem_size_bytes\": %u,\n"
          "  \"compiler_3d_header_size\": %zu,\n"
          "  \"compute_upload_header_size\": 0,\n"
          "  \"compute_entry_offset\": 0,\n"
          "  \"compute_entry_alignment\": 128,\n"
          "  \"root_table_size\": %zu,\n"
          "  \"root_table_set0_offset\": %zu,\n"
          "  \"set0_binding0_offset\": %u,\n"
          "  \"set0_size\": %u,\n"
          "  \"cbuf_map\": [\n",
          info->sm, shader.code_size, info->num_instrs, info->num_gprs,
          info->num_control_barriers, info->slm_size, info->crs_size,
          info->cs.local_size[0], info->cs.local_size[1], info->cs.local_size[2],
          info->cs.smem_size, sizeof(info->hdr),
          sizeof(struct nvk_root_descriptor_table),
          offsetof(struct nvk_root_descriptor_table, sets[0]),
          nvk_layout->binding[0].offset,
          nvk_layout->non_variable_descriptor_buffer_size);
   for (uint32_t i = 0; i < shader.cbuf_map.cbuf_count; i++) {
      const struct nvk_cbuf *cbuf = &shader.cbuf_map.cbufs[i];
      printf("    {\"index\": %u, \"type\": %u, \"desc_set\": %u, "
             "\"dynamic_idx\": %u, \"desc_offset\": %u}%s\n",
             i, cbuf->type, cbuf->desc_set, cbuf->dynamic_idx,
             cbuf->desc_offset, i + 1 < shader.cbuf_map.cbuf_count ? "," : "");
   }
   puts("  ]\n}");

   nak_shader_bin_destroy(captured.nak);
   nak_shader_bin_destroy(shader.nak);
   vk_descriptor_set_layout_unref(&dev.vk, layout);
   nak_compiler_destroy(pdev.nak);
   glsl_type_singleton_decref();
   return 0;
}
