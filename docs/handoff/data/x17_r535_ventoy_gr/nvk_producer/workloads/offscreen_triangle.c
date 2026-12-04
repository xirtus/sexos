// SPDX-License-Identifier: GPL-3.0-only
// Paired 4x4 R535/NVK clear and fullscreen-triangle command oracle.
#define _POSIX_C_SOURCE 200809L
#include <vulkan/vulkan.h>

#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define PAGE_BYTES 4096u
#define WIDTH 4u
#define HEIGHT 4u
#define PIXEL_BYTES (WIDTH * HEIGHT * 4u)
#define READBACK_WITNESS_HEADER_BYTES 32u

#define VK_CHECK(call) do { \
    VkResult result_ = (call); \
    if (result_ != VK_SUCCESS) { \
        fprintf(stderr, "%s: VkResult %d\n", #call, (int)result_); \
        exit(2); \
    } \
} while (0)

static void write_file(const char *dir, const char *name, const void *data, size_t len) {
    char path[1024];
    if (snprintf(path, sizeof(path), "%s/%s", dir, name) >= (int)sizeof(path)) {
        fprintf(stderr, "output path too long\n");
        exit(2);
    }
    FILE *file = fopen(path, "wb");
    if (!file || fwrite(data, 1, len, file) != len || fclose(file) != 0) {
        fprintf(stderr, "cannot write %s\n", path);
        exit(2);
    }
}

static void store_le64(uint8_t *output, uint64_t value) {
    for (size_t i = 0; i < 8; ++i) {
        output[i] = (uint8_t)value;
        value >>= 8;
    }
}

static void *read_spirv(const char *path, size_t *size) {
    FILE *file = fopen(path, "rb");
    if (!file || fseek(file, 0, SEEK_END) || (*size = (size_t)ftell(file)) < 20 ||
        *size > (1u << 20) || (*size % 4) || fseek(file, 0, SEEK_SET)) {
        fprintf(stderr, "invalid SPIR-V file: %s\n", path);
        exit(2);
    }
    void *data = malloc(*size);
    if (!data || fread(data, 1, *size, file) != *size || fclose(file) ||
        *(const uint32_t *)data != UINT32_C(0x07230203)) {
        fprintf(stderr, "cannot read SPIR-V file: %s\n", path);
        exit(2);
    }
    return data;
}

static uint32_t memory_type(const VkPhysicalDeviceMemoryProperties *props,
                            uint32_t allowed, VkMemoryPropertyFlags required,
                            VkMemoryPropertyFlags preferred) {
    uint32_t fallback = UINT32_MAX;
    for (uint32_t i = 0; i < props->memoryTypeCount; ++i) {
        if (!(allowed & (UINT32_C(1) << i))) continue;
        VkMemoryPropertyFlags flags = props->memoryTypes[i].propertyFlags;
        if ((flags & required) != required) continue;
        if ((flags & preferred) == preferred) return i;
        if (fallback == UINT32_MAX) fallback = i;
    }
    if (fallback == UINT32_MAX) {
        fprintf(stderr, "no memory type for flags %#x\n", required);
        exit(2);
    }
    return fallback;
}

static VkShaderModule shader_module(VkDevice device, const char *path,
                                    const char *output_dir, const char *name) {
    size_t size;
    void *bytes = read_spirv(path, &size);
    write_file(output_dir, name, bytes, size);
    VkShaderModuleCreateInfo info = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = size, .pCode = bytes };
    VkShaderModule module;
    VK_CHECK(vkCreateShaderModule(device, &info, NULL, &module));
    free(bytes);
    return module;
}


static void mark_submit(const char *event) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) {
        perror("clock_gettime");
        exit(2);
    }
    printf("submit_seq=1 %s=%" PRIu64 "\n", event,
           (uint64_t)now.tv_sec * UINT64_C(1000000000) + (uint64_t)now.tv_nsec);
}

int main(int argc, char **argv) {
    if ((argc != 3 && (argc != 4 || strcmp(argv[3], "--no-draw") != 0)) ||
        !getenv("X17_ORACLE_OUTPUT")) {
        fprintf(stderr, "usage: X17_ORACLE_OUTPUT=NEW_DIR %s vertex.spv fragment.spv [--no-draw]\n",
                argv[0]);
        return 2;
    }
    const int draw = argc == 3;
    const char *output_dir = getenv("X17_ORACLE_OUTPUT");
    uint8_t initial[PAGE_BYTES], expected[PAGE_BYTES];
    for (size_t i = 0; i < PAGE_BYTES; ++i) initial[i] = (uint8_t)(0xa7 ^ (i * 73u));
    memcpy(expected, initial, PAGE_BYTES);
    for (size_t i = 0; i < PIXEL_BYTES; i += 4) {
        expected[i + 0] = draw ? 255 : 0;
        expected[i + 1] = 0;
        expected[i + 2] = draw ? 0 : 255;
        expected[i + 3] = 255;
    }
    write_file(output_dir, "initial.bin", initial, PAGE_BYTES);

    VkApplicationInfo application = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "x17-ga104-offscreen-oracle", .apiVersion = VK_API_VERSION_1_1 };
    VkInstanceCreateInfo instance_info = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &application };
    VkInstance instance;
    VK_CHECK(vkCreateInstance(&instance_info, NULL, &instance));
    uint32_t device_count = 0;
    VK_CHECK(vkEnumeratePhysicalDevices(instance, &device_count, NULL));
    if (!device_count || device_count > 32) {
        fprintf(stderr, "GPU count %u\n", device_count);
        return 2;
    }
    VkPhysicalDevice devices[32], physical = VK_NULL_HANDLE;
    VK_CHECK(vkEnumeratePhysicalDevices(instance, &device_count, devices));
    VkPhysicalDeviceProperties properties;
    for (uint32_t i = 0; i < device_count; ++i) {
        vkGetPhysicalDeviceProperties(devices[i], &properties);
        if (properties.vendorID == 0x10de && properties.deviceID == 0x24dd) {
            physical = devices[i];
            break;
        }
    }
    if (physical == VK_NULL_HANDLE) {
        fprintf(stderr, "GA104M 10de:24dd not enumerated\n");
        return 2;
    }
    VkFormatProperties format;
    vkGetPhysicalDeviceFormatProperties(physical, VK_FORMAT_R8G8B8A8_UNORM, &format);
    if ((format.optimalTilingFeatures &
         (VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT)) !=
        (VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT)) {
        fprintf(stderr, "RGBA8 optimal color attachment/transfer source unsupported\n");
        return 2;
    }
    printf("gpu=%s vendor=%#x device=%#x api=%u format=RGBA8_UNORM tiling=optimal\n",
           properties.deviceName, properties.vendorID, properties.deviceID, properties.apiVersion);
    uint32_t family_count = 0, family = UINT32_MAX;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, NULL);
    VkQueueFamilyProperties *families = calloc(family_count, sizeof(*families));
    if (!families) return 2;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, families);
    for (uint32_t i = 0; i < family_count; ++i) {
        if ((families[i].queueFlags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_TRANSFER_BIT)) ==
            (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_TRANSFER_BIT) && families[i].queueCount) {
            family = i;
            break;
        }
    }
    free(families);
    if (family == UINT32_MAX) { fprintf(stderr, "no graphics/transfer queue\n"); return 2; }
    float priority = 1.0f;
    VkDeviceQueueCreateInfo queue_info = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority };
    const char *extensions[] = { VK_KHR_BUFFER_DEVICE_ADDRESS_EXTENSION_NAME };
    VkPhysicalDeviceBufferDeviceAddressFeaturesKHR address_feature = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES_KHR,
        .bufferDeviceAddress = VK_TRUE };
    VkDeviceCreateInfo device_info = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .pNext = &address_feature, .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
        .enabledExtensionCount = 1, .ppEnabledExtensionNames = extensions };
    VkDevice device;
    VK_CHECK(vkCreateDevice(physical, &device_info, NULL, &device));
    PFN_vkGetBufferDeviceAddressKHR get_buffer_address =
        (PFN_vkGetBufferDeviceAddressKHR)vkGetDeviceProcAddr(device, "vkGetBufferDeviceAddressKHR");
    if (!get_buffer_address) {
        fprintf(stderr, "vkGetBufferDeviceAddressKHR unavailable\n");
        return 2;
    }
    VkQueue queue;
    vkGetDeviceQueue(device, family, 0, &queue);

    VkPhysicalDeviceMemoryProperties memory_props;
    vkGetPhysicalDeviceMemoryProperties(physical, &memory_props);
    VkImageCreateInfo image_info = { .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D, .format = VK_FORMAT_R8G8B8A8_UNORM,
        .extent = { WIDTH, HEIGHT, 1 }, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE, .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED };
    VkImage image;
    VK_CHECK(vkCreateImage(device, &image_info, NULL, &image));
    VkMemoryRequirements image_req;
    vkGetImageMemoryRequirements(device, image, &image_req);
    uint32_t image_type = memory_type(&memory_props, image_req.memoryTypeBits,
                                      VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
    VkMemoryAllocateInfo image_alloc = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = image_req.size, .memoryTypeIndex = image_type };
    VkDeviceMemory image_memory;
    VK_CHECK(vkAllocateMemory(device, &image_alloc, NULL, &image_memory));
    VK_CHECK(vkBindImageMemory(device, image, image_memory, 0));
    uint32_t image_heap = memory_props.memoryTypes[image_type].heapIndex;
    printf("queue_family=%u image_type=%u image_heap=%u heap_bytes=%" PRIu64
           " image_flags=%#x\n", family, image_type, image_heap,
           (uint64_t)memory_props.memoryHeaps[image_heap].size,
           memory_props.memoryTypes[image_type].propertyFlags);

    VkImageViewCreateInfo view_info = { .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        .image = image, .viewType = VK_IMAGE_VIEW_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 } };
    VkImageView view;
    VK_CHECK(vkCreateImageView(device, &view_info, NULL, &view));
    VkBufferCreateInfo buffer_info = { .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = PAGE_BYTES, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT |
            VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT_KHR,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE };
    VkBuffer readback;
    VK_CHECK(vkCreateBuffer(device, &buffer_info, NULL, &readback));
    VkMemoryRequirements buffer_req;
    vkGetBufferMemoryRequirements(device, readback, &buffer_req);
    uint32_t buffer_type = memory_type(&memory_props, buffer_req.memoryTypeBits,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    VkMemoryAllocateFlagsInfo buffer_alloc_flags = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
        .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT_KHR };
    VkMemoryAllocateInfo buffer_alloc = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .pNext = &buffer_alloc_flags, .allocationSize = buffer_req.size, .memoryTypeIndex = buffer_type };
    VkDeviceMemory buffer_memory;
    VK_CHECK(vkAllocateMemory(device, &buffer_alloc, NULL, &buffer_memory));
    const VkDeviceSize readback_memory_offset = 0;
    VK_CHECK(vkBindBufferMemory(device, readback, buffer_memory, readback_memory_offset));
    const VkBufferDeviceAddressInfoKHR address_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO_KHR, .buffer = readback };
    const VkDeviceAddress readback_va = get_buffer_address(device, &address_info);
    if (!readback_va) {
        fprintf(stderr, "readback buffer has no device address\n");
        return 2;
    }
    void *mapped;
    VK_CHECK(vkMapMemory(device, buffer_memory, readback_memory_offset, VK_WHOLE_SIZE, 0, &mapped));
    memcpy(mapped, initial, PAGE_BYTES);
    int coherent = (memory_props.memoryTypes[buffer_type].propertyFlags &
                    VK_MEMORY_PROPERTY_HOST_COHERENT_BIT) != 0;
    VkMappedMemoryRange range = { .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
        .memory = buffer_memory, .offset = 0, .size = VK_WHOLE_SIZE };
    if (!coherent) VK_CHECK(vkFlushMappedMemoryRanges(device, 1, &range));

    VkAttachmentDescription attachment = { .format = VK_FORMAT_R8G8B8A8_UNORM,
        .samples = VK_SAMPLE_COUNT_1_BIT, .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
        .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
        .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE,
        .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
        .finalLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL };
    VkAttachmentReference reference = { .attachment = 0,
        .layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL };
    VkSubpassDescription subpass = { .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS,
        .colorAttachmentCount = 1, .pColorAttachments = &reference };
    VkSubpassDependency dependency = { .srcSubpass = VK_SUBPASS_EXTERNAL, .dstSubpass = 0,
        .srcStageMask = VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
        .dstStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        .dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT };
    VkRenderPassCreateInfo render_info = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        .attachmentCount = 1, .pAttachments = &attachment,
        .subpassCount = 1, .pSubpasses = &subpass,
        .dependencyCount = 1, .pDependencies = &dependency };
    VkRenderPass render_pass;
    VK_CHECK(vkCreateRenderPass(device, &render_info, NULL, &render_pass));
    VkFramebufferCreateInfo framebuffer_info = { .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
        .renderPass = render_pass, .attachmentCount = 1, .pAttachments = &view,
        .width = WIDTH, .height = HEIGHT, .layers = 1 };
    VkFramebuffer framebuffer;
    VK_CHECK(vkCreateFramebuffer(device, &framebuffer_info, NULL, &framebuffer));

    VkShaderModule vertex = shader_module(device, argv[1], output_dir, "vertex_used.spv");
    VkShaderModule fragment = shader_module(device, argv[2], output_dir, "fragment_used.spv");
    VkPipelineShaderStageCreateInfo stages[2] = {
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
          .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = vertex, .pName = "main" },
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
          .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .module = fragment, .pName = "main" },
    };
    VkPipelineLayoutCreateInfo pipeline_layout_info = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO };
    VkPipelineLayout pipeline_layout;
    VK_CHECK(vkCreatePipelineLayout(device, &pipeline_layout_info, NULL, &pipeline_layout));
    VkPipelineVertexInputStateCreateInfo vertex_input = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO };
    VkPipelineInputAssemblyStateCreateInfo assembly = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST };
    VkViewport viewport = { .x = 0, .y = 0, .width = WIDTH, .height = HEIGHT,
        .minDepth = 0, .maxDepth = 1 };
    VkRect2D scissor = { .offset = {0, 0}, .extent = {WIDTH, HEIGHT} };
    VkPipelineViewportStateCreateInfo viewport_state = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        .viewportCount = 1, .pViewports = &viewport,
        .scissorCount = 1, .pScissors = &scissor };
    VkPipelineRasterizationStateCreateInfo raster = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        .polygonMode = VK_POLYGON_MODE_FILL, .cullMode = VK_CULL_MODE_NONE,
        .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE, .lineWidth = 1.0f };
    VkPipelineMultisampleStateCreateInfo multisample = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT };
    VkPipelineColorBlendAttachmentState blend_attachment = {
        .colorWriteMask = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT |
                          VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT };
    VkPipelineColorBlendStateCreateInfo blend = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
        .attachmentCount = 1, .pAttachments = &blend_attachment };
    VkGraphicsPipelineCreateInfo graphics_info = {
        .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .stageCount = 2, .pStages = stages, .pVertexInputState = &vertex_input,
        .pInputAssemblyState = &assembly, .pViewportState = &viewport_state,
        .pRasterizationState = &raster, .pMultisampleState = &multisample,
        .pColorBlendState = &blend, .layout = pipeline_layout,
        .renderPass = render_pass, .subpass = 0 };
    VkPipeline pipeline;
    VK_CHECK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1,
                                        &graphics_info, NULL, &pipeline));

    VkCommandPoolCreateInfo pool_info = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .queueFamilyIndex = family };
    VkCommandPool command_pool;
    VK_CHECK(vkCreateCommandPool(device, &pool_info, NULL, &command_pool));
    VkCommandBufferAllocateInfo command_info = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = command_pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        .commandBufferCount = 1 };
    VkCommandBuffer command;
    VK_CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
    VkCommandBufferBeginInfo begin = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    VK_CHECK(vkBeginCommandBuffer(command, &begin));
    VkClearValue clear = { .color = { .float32 = {0.0f, 0.0f, 1.0f, 1.0f} } };
    VkRenderPassBeginInfo render_begin = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        .renderPass = render_pass, .framebuffer = framebuffer,
        .renderArea = { .offset = {0, 0}, .extent = {WIDTH, HEIGHT} },
        .clearValueCount = 1, .pClearValues = &clear };
    vkCmdBeginRenderPass(command, &render_begin, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_GRAPHICS, pipeline);
    if (draw) vkCmdDraw(command, 3, 1, 0, 0);
    vkCmdEndRenderPass(command);
    VkImageMemoryBarrier image_barrier = { .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
        .oldLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        .newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = image,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 } };
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &image_barrier);
    VkBufferImageCopy image_copy = { .bufferOffset = 0,
        .imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
        .imageExtent = {WIDTH, HEIGHT, 1} };
    vkCmdCopyImageToBuffer(command, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                           readback, 1, &image_copy);
    VkBufferMemoryBarrier readback_barrier = { .sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .buffer = readback, .offset = 0, .size = PAGE_BYTES };
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 0, NULL, 1, &readback_barrier, 0, NULL);
    VK_CHECK(vkEndCommandBuffer(command));
    VkFenceCreateInfo fence_info = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    VkFence fence;
    VK_CHECK(vkCreateFence(device, &fence_info, NULL, &fence));
    VkSubmitInfo submit = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .commandBufferCount = 1, .pCommandBuffers = &command };
    mark_submit("before_submit_ns");
    VK_CHECK(vkQueueSubmit(queue, 1, &submit, fence));
    VK_CHECK(vkWaitForFences(device, 1, &fence, VK_TRUE, UINT64_C(10000000000)));
    mark_submit("after_fence_ns");
    if (!coherent) VK_CHECK(vkInvalidateMappedMemoryRanges(device, 1, &range));
    uint8_t witness[READBACK_WITNESS_HEADER_BYTES + PAGE_BYTES] = "NVKRDB1";
    store_le64(witness + 8, readback_va);
    store_le64(witness + 16, readback_memory_offset);
    store_le64(witness + 24, PAGE_BYTES);
    uint8_t *observed = witness + READBACK_WITNESS_HEADER_BYTES;
    memcpy(observed, mapped, PAGE_BYTES);
    write_file(output_dir, "readback-witness.bin", witness, sizeof(witness));
    write_file(output_dir, "readback.bin", observed, PAGE_BYTES);
    write_file(output_dir, "pixels.bin", observed, PIXEL_BYTES);
    size_t bad = 0;
    while (bad < PAGE_BYTES && observed[bad] == expected[bad]) ++bad;
    printf("draw=%d clear=0000ffff fragment=ff0000ff fence=0 full_page_match=%s",
           draw, bad == PAGE_BYTES ? "yes" : "no");
    if (bad != PAGE_BYTES) printf(" first_bad_byte=%zu", bad);
    putchar('\n');

    vkDestroyFence(device, fence, NULL);
    vkDestroyCommandPool(device, command_pool, NULL);
    vkDestroyPipeline(device, pipeline, NULL);
    vkDestroyPipelineLayout(device, pipeline_layout, NULL);
    vkDestroyShaderModule(device, fragment, NULL);
    vkDestroyShaderModule(device, vertex, NULL);
    vkDestroyFramebuffer(device, framebuffer, NULL);
    vkDestroyRenderPass(device, render_pass, NULL);
    vkDestroyImageView(device, view, NULL);
    vkUnmapMemory(device, buffer_memory);
    vkDestroyBuffer(device, readback, NULL);
    vkDestroyImage(device, image, NULL);
    vkFreeMemory(device, buffer_memory, NULL);
    vkFreeMemory(device, image_memory, NULL);
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    return bad == PAGE_BYTES ? 0 : 3;
}
