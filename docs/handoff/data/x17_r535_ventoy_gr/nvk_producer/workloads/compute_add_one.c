// SPDX-License-Identifier: GPL-3.0-only
// One real GA104 NVK dispatch with a full-page device-local readback.
#define _POSIX_C_SOURCE 200809L
#include <vulkan/vulkan.h>

#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define PAGE_BYTES 4096u
#define INPUT_VALUE UINT32_C(0xa5a55a59)
#define OUTPUT_SENTINEL UINT32_C(0xdecafbad)
#define EXPECTED_OUTPUT (INPUT_VALUE + UINT32_C(1))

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

static void make_buffer(VkDevice device, const VkPhysicalDeviceMemoryProperties *props,
                        VkBufferUsageFlags usage, VkMemoryPropertyFlags required,
                        VkMemoryPropertyFlags preferred, VkBuffer *buffer,
                        VkDeviceMemory *memory, uint32_t *type) {
    VkBufferCreateInfo info = { .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = PAGE_BYTES, .usage = usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE };
    VK_CHECK(vkCreateBuffer(device, &info, NULL, buffer));
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(device, *buffer, &req);
    *type = memory_type(props, req.memoryTypeBits, required, preferred);
    VkMemoryAllocateInfo alloc = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = req.size, .memoryTypeIndex = *type };
    VK_CHECK(vkAllocateMemory(device, &alloc, NULL, memory));
    VK_CHECK(vkBindBufferMemory(device, *buffer, *memory, 0));
}

static void barrier(VkCommandBuffer command, VkBuffer buffer,
                    VkPipelineStageFlags before, VkPipelineStageFlags after,
                    VkAccessFlags source, VkAccessFlags destination) {
    VkBufferMemoryBarrier memory = { .sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
        .srcAccessMask = source, .dstAccessMask = destination,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .buffer = buffer, .offset = 0, .size = PAGE_BYTES };
    vkCmdPipelineBarrier(command, before, after, 0, 0, NULL, 1, &memory, 0, NULL);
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
    if ((argc != 2 && (argc != 3 || strcmp(argv[2], "--no-dispatch") != 0)) ||
        !getenv("X17_ORACLE_OUTPUT")) {
        fprintf(stderr, "usage: X17_ORACLE_OUTPUT=NEW_DIR %s shader.spv [--no-dispatch]\n",
                argv[0]);
        return 2;
    }
    const int dispatch = argc == 2;
    const char *output_dir = getenv("X17_ORACLE_OUTPUT");
    size_t shader_size;
    void *shader_bytes = read_spirv(argv[1], &shader_size);
    write_file(output_dir, "shader_used.spv", shader_bytes, shader_size);
    uint8_t initial[PAGE_BYTES], expected[PAGE_BYTES];
    for (size_t i = 0; i < PAGE_BYTES; ++i) initial[i] = (uint8_t)(0x5a ^ (i * 131u));
    uint32_t input = INPUT_VALUE, sentinel = OUTPUT_SENTINEL;
    memcpy(initial, &input, sizeof(input));
    memcpy(initial + sizeof(input), &sentinel, sizeof(sentinel));
    memcpy(expected, initial, PAGE_BYTES);
    uint32_t output = dispatch ? EXPECTED_OUTPUT : OUTPUT_SENTINEL;
    memcpy(expected + sizeof(input), &output, sizeof(output));
    write_file(output_dir, "initial.bin", initial, PAGE_BYTES);

    VkInstance instance;
    VkApplicationInfo application = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "x17-ga104-compute-oracle", .apiVersion = VK_API_VERSION_1_1 };
    VkInstanceCreateInfo instance_info = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &application };
    VK_CHECK(vkCreateInstance(&instance_info, NULL, &instance));
    uint32_t count = 0;
    VK_CHECK(vkEnumeratePhysicalDevices(instance, &count, NULL));
    if (!count || count > 32) { fprintf(stderr, "GPU count %u\n", count); return 2; }
    VkPhysicalDevice devices[32], physical = VK_NULL_HANDLE;
    VK_CHECK(vkEnumeratePhysicalDevices(instance, &count, devices));
    VkPhysicalDeviceProperties properties;
    for (uint32_t i = 0; i < count; ++i) {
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
    printf("gpu=%s vendor=%#x device=%#x api=%u\n", properties.deviceName,
           properties.vendorID, properties.deviceID, properties.apiVersion);
    uint32_t family_count = 0, family = UINT32_MAX;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, NULL);
    VkQueueFamilyProperties *families = calloc(family_count, sizeof(*families));
    if (!families) return 2;
    vkGetPhysicalDeviceQueueFamilyProperties(physical, &family_count, families);
    for (uint32_t i = 0; i < family_count; ++i) {
        if ((families[i].queueFlags & (VK_QUEUE_COMPUTE_BIT | VK_QUEUE_TRANSFER_BIT)) ==
            (VK_QUEUE_COMPUTE_BIT | VK_QUEUE_TRANSFER_BIT) && families[i].queueCount) {
            family = i;
            break;
        }
    }
    free(families);
    if (family == UINT32_MAX) { fprintf(stderr, "no compute/transfer queue\n"); return 2; }
    float priority = 1.0f;
    VkDeviceQueueCreateInfo queue_info = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority };
    VkDeviceCreateInfo device_info = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info };
    VkDevice device;
    VK_CHECK(vkCreateDevice(physical, &device_info, NULL, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, family, 0, &queue);

    VkPhysicalDeviceMemoryProperties memory_props;
    vkGetPhysicalDeviceMemoryProperties(physical, &memory_props);
    VkBuffer staging, target;
    VkDeviceMemory staging_memory, target_memory;
    uint32_t staging_type, target_type;
    make_buffer(device, &memory_props, VK_BUFFER_USAGE_TRANSFER_SRC_BIT |
        VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT,
        VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, &staging, &staging_memory, &staging_type);
    make_buffer(device, &memory_props, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
        VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
        VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0, &target, &target_memory, &target_type);
    uint32_t target_heap = memory_props.memoryTypes[target_type].heapIndex;
    printf("queue_family=%u staging_type=%u target_type=%u target_heap=%u "
           "target_heap_bytes=%" PRIu64 " target_flags=%#x\n", family, staging_type,
           target_type, target_heap, (uint64_t)memory_props.memoryHeaps[target_heap].size,
           memory_props.memoryTypes[target_type].propertyFlags);
    void *staging_map;
    VK_CHECK(vkMapMemory(device, staging_memory, 0, VK_WHOLE_SIZE, 0, &staging_map));
    memcpy(staging_map, initial, PAGE_BYTES);
    int coherent = (memory_props.memoryTypes[staging_type].propertyFlags &
                    VK_MEMORY_PROPERTY_HOST_COHERENT_BIT) != 0;
    VkMappedMemoryRange mapped_range = { .sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
        .memory = staging_memory, .offset = 0, .size = VK_WHOLE_SIZE };
    if (!coherent) VK_CHECK(vkFlushMappedMemoryRanges(device, 1, &mapped_range));

    VkDescriptorSetLayoutBinding binding = { .binding = 0,
        .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT };
    VkDescriptorSetLayoutCreateInfo layout_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 1, .pBindings = &binding };
    VkDescriptorSetLayout set_layout;
    VK_CHECK(vkCreateDescriptorSetLayout(device, &layout_info, NULL, &set_layout));
    VkPipelineLayoutCreateInfo pipeline_layout_info = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &set_layout };
    VkPipelineLayout pipeline_layout;
    VK_CHECK(vkCreatePipelineLayout(device, &pipeline_layout_info, NULL, &pipeline_layout));
    VkShaderModuleCreateInfo shader_info = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = shader_size, .pCode = shader_bytes };
    VkShaderModule shader;
    VK_CHECK(vkCreateShaderModule(device, &shader_info, NULL, &shader));
    VkPipelineShaderStageCreateInfo stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
        .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = shader, .pName = "main" };
    VkComputePipelineCreateInfo pipeline_info = { .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = stage, .layout = pipeline_layout };
    VkPipeline pipeline;
    VK_CHECK(vkCreateComputePipelines(device, VK_NULL_HANDLE, 1, &pipeline_info, NULL, &pipeline));

    VkDescriptorPoolSize pool_size = { .type = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .descriptorCount = 1 };
    VkDescriptorPoolCreateInfo pool_info = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &pool_size };
    VkDescriptorPool pool;
    VK_CHECK(vkCreateDescriptorPool(device, &pool_info, NULL, &pool));
    VkDescriptorSetAllocateInfo set_info = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .descriptorPool = pool, .descriptorSetCount = 1, .pSetLayouts = &set_layout };
    VkDescriptorSet set;
    VK_CHECK(vkAllocateDescriptorSets(device, &set_info, &set));
    VkDescriptorBufferInfo descriptor = { .buffer = target, .offset = 0, .range = PAGE_BYTES };
    VkWriteDescriptorSet write = { .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
        .dstSet = set, .dstBinding = 0, .descriptorCount = 1,
        .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &descriptor };
    vkUpdateDescriptorSets(device, 1, &write, 0, NULL);

    VkCommandPoolCreateInfo command_pool_info = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .queueFamilyIndex = family };
    VkCommandPool command_pool;
    VK_CHECK(vkCreateCommandPool(device, &command_pool_info, NULL, &command_pool));
    VkCommandBufferAllocateInfo command_info = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = command_pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        .commandBufferCount = 1 };
    VkCommandBuffer command;
    VK_CHECK(vkAllocateCommandBuffers(device, &command_info, &command));
    VkCommandBufferBeginInfo begin = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    VK_CHECK(vkBeginCommandBuffer(command, &begin));
    VkBufferCopy copy = { .srcOffset = 0, .dstOffset = 0, .size = PAGE_BYTES };
    vkCmdCopyBuffer(command, staging, target, 1, &copy);
    barrier(command, target, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT);
    vkCmdBindPipeline(command, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdBindDescriptorSets(command, VK_PIPELINE_BIND_POINT_COMPUTE,
                            pipeline_layout, 0, 1, &set, 0, NULL);
    if (dispatch) vkCmdDispatch(command, 1, 1, 1);
    barrier(command, target, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_SHADER_WRITE_BIT,
            VK_ACCESS_TRANSFER_READ_BIT);
    vkCmdCopyBuffer(command, target, staging, 1, &copy);
    barrier(command, staging, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_HOST_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_ACCESS_HOST_READ_BIT);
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
    if (!coherent) VK_CHECK(vkInvalidateMappedMemoryRanges(device, 1, &mapped_range));
    write_file(output_dir, "readback.bin", staging_map, PAGE_BYTES);
    uint32_t observed;
    memcpy(&observed, (const uint8_t *)staging_map + sizeof(input), sizeof(observed));
    size_t bad = 0;
    while (bad < PAGE_BYTES && ((const uint8_t *)staging_map)[bad] == expected[bad]) ++bad;
    printf("dispatch=%d input=%#x output=%#x expected=%#x fence=0 full_page_match=%s",
           dispatch, input, observed, output, bad == PAGE_BYTES ? "yes" : "no");
    if (bad != PAGE_BYTES) printf(" first_bad_byte=%zu", bad);
    putchar('\n');

    vkDestroyFence(device, fence, NULL);
    vkDestroyCommandPool(device, command_pool, NULL);
    vkDestroyDescriptorPool(device, pool, NULL);
    vkDestroyPipeline(device, pipeline, NULL);
    vkDestroyShaderModule(device, shader, NULL);
    vkDestroyPipelineLayout(device, pipeline_layout, NULL);
    vkDestroyDescriptorSetLayout(device, set_layout, NULL);
    vkUnmapMemory(device, staging_memory);
    vkDestroyBuffer(device, staging, NULL);
    vkDestroyBuffer(device, target, NULL);
    vkFreeMemory(device, staging_memory, NULL);
    vkFreeMemory(device, target_memory, NULL);
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    free(shader_bytes);
    return bad == PAGE_BYTES ? 0 : 3;
}
