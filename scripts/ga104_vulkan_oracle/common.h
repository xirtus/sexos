// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <vulkan/vulkan.h>

#define WAIT_NS UINT64_C(10000000000)
#define REQUIRE(condition) do { \
    if (!(condition)) { fprintf(stderr, "%s failed\n", #condition); exit(2); } \
} while (0)
#define VK(call) do { \
    VkResult result = (call); \
    if (result != VK_SUCCESS) { \
        fprintf(stderr, "%s returned %d\n", #call, result); exit(2); \
    } \
} while (0)

static inline uint64_t monotonic_ns(void)
{
    struct timespec now;
    REQUIRE(clock_gettime(CLOCK_MONOTONIC, &now) == 0);
    return (uint64_t)now.tv_sec * UINT64_C(1000000000) + (uint64_t)now.tv_nsec;
}

static inline void write_output(const char *name, const void *data, size_t size)
{
    const char *directory = getenv("X17_ORACLE_OUTPUT");
    char path[4096];
    REQUIRE(directory);
    REQUIRE(snprintf(path, sizeof(path), "%s/%s", directory, name) < (int)sizeof(path));
    FILE *output = fopen(path, "wbx");
    REQUIRE(output);
    REQUIRE(fwrite(data, 1, size, output) == size);
    REQUIRE(fclose(output) == 0);
}

struct gpu {
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t family;
    VkCommandPool pool;
    VkCommandBuffer command;
    VkFence fence;
    VkPhysicalDeviceMemoryProperties memory;
};

static inline struct gpu open_instance(uint32_t extension_count, const char *const *extensions)
{
    struct gpu gpu = {0};
    VkApplicationInfo app = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "GA104 Vulkan oracle", .apiVersion = VK_API_VERSION_1_2};
    VkInstanceCreateInfo create = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app, .enabledExtensionCount = extension_count,
        .ppEnabledExtensionNames = extensions};
    VK(vkCreateInstance(&create, NULL, &gpu.instance));
    uint32_t count = 0;
    VK(vkEnumeratePhysicalDevices(gpu.instance, &count, NULL));
    VkPhysicalDevice *devices = calloc(count, sizeof(*devices));
    REQUIRE(count && devices);
    VK(vkEnumeratePhysicalDevices(gpu.instance, &count, devices));
    for (uint32_t i = 0; i < count; i++) {
        VkPhysicalDeviceProperties properties;
        vkGetPhysicalDeviceProperties(devices[i], &properties);
        if (properties.vendorID == 0x10de && properties.deviceID == 0x24dd) {
            REQUIRE(!gpu.physical);
            gpu.physical = devices[i];
            printf("device=%s api=%u driverVersion=%u timestampPeriod=%g\n",
                   properties.deviceName, properties.apiVersion, properties.driverVersion,
                   properties.limits.timestampPeriod);
        }
    }
    free(devices);
    REQUIRE(gpu.physical);
    vkGetPhysicalDeviceMemoryProperties(gpu.physical, &gpu.memory);
    return gpu;
}

static inline void open_queue(struct gpu *gpu, VkSurfaceKHR surface)
{
    uint32_t count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu->physical, &count, NULL);
    VkQueueFamilyProperties *families = calloc(count, sizeof(*families));
    REQUIRE(count && families);
    vkGetPhysicalDeviceQueueFamilyProperties(gpu->physical, &count, families);
    for (gpu->family = 0; gpu->family < count; gpu->family++) {
        VkQueueFamilyProperties family = families[gpu->family];
        if (!(family.queueFlags & VK_QUEUE_GRAPHICS_BIT) || !family.queueCount)
            continue;
        VkBool32 supported = VK_TRUE;
        if (surface)
            VK(vkGetPhysicalDeviceSurfaceSupportKHR(gpu->physical, gpu->family, surface, &supported));
        if (supported)
            break;
    }
    REQUIRE(gpu->family < count);
    printf("queue_family=%u timestamp_valid_bits=%u\n", gpu->family,
           families[gpu->family].timestampValidBits);
    free(families);
    float priority = 1;
    VkDeviceQueueCreateInfo queue = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = gpu->family, .queueCount = 1, .pQueuePriorities = &priority};
    const char *swapchain = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    VkDeviceCreateInfo device = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue,
        .enabledExtensionCount = surface ? 1 : 0, .ppEnabledExtensionNames = &swapchain};
    VK(vkCreateDevice(gpu->physical, &device, NULL, &gpu->device));
    vkGetDeviceQueue(gpu->device, gpu->family, 0, &gpu->queue);
    VkCommandPoolCreateInfo pool = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = gpu->family};
    VK(vkCreateCommandPool(gpu->device, &pool, NULL, &gpu->pool));
    VkCommandBufferAllocateInfo allocate = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = gpu->pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    VK(vkAllocateCommandBuffers(gpu->device, &allocate, &gpu->command));
    VkFenceCreateInfo fence = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    VK(vkCreateFence(gpu->device, &fence, NULL, &gpu->fence));
}

struct buffer {
    VkBuffer handle;
    VkDeviceMemory memory;
    void *map;
    VkMemoryPropertyFlags flags;
};

static inline struct buffer make_buffer(struct gpu gpu, const char *role, VkDeviceSize size,
                                        VkBufferUsageFlags usage, VkMemoryPropertyFlags required)
{
    struct buffer buffer = {0};
    VkBufferCreateInfo create = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = size, .usage = usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE};
    VK(vkCreateBuffer(gpu.device, &create, NULL, &buffer.handle));
    VkMemoryRequirements requirements;
    vkGetBufferMemoryRequirements(gpu.device, buffer.handle, &requirements);
    uint32_t type;
    for (type = 0; type < gpu.memory.memoryTypeCount; type++) {
        buffer.flags = gpu.memory.memoryTypes[type].propertyFlags;
        if ((requirements.memoryTypeBits & (1u << type)) && (buffer.flags & required) == required)
            break;
    }
    REQUIRE(type < gpu.memory.memoryTypeCount);
    printf("role=%s bytes=%" PRIu64 " memory_type=%u memory_flags=%#x\n",
           role, (uint64_t)size, type, buffer.flags);
    VkMemoryAllocateInfo allocate = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = requirements.size, .memoryTypeIndex = type};
    VK(vkAllocateMemory(gpu.device, &allocate, NULL, &buffer.memory));
    VK(vkBindBufferMemory(gpu.device, buffer.handle, buffer.memory, 0));
    if (required & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT)
        VK(vkMapMemory(gpu.device, buffer.memory, 0, VK_WHOLE_SIZE, 0, &buffer.map));
    return buffer;
}

static inline void sync_cpu(struct gpu gpu, struct buffer buffer, int flush)
{
    if (buffer.flags & VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)
        return;
    VkMappedMemoryRange range = {.sType = VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE,
        .memory = buffer.memory, .size = VK_WHOLE_SIZE};
    if (flush)
        VK(vkFlushMappedMemoryRanges(gpu.device, 1, &range));
    else
        VK(vkInvalidateMappedMemoryRanges(gpu.device, 1, &range));
}

static inline void destroy_buffer(struct gpu gpu, struct buffer buffer)
{
    if (buffer.map)
        vkUnmapMemory(gpu.device, buffer.memory);
    vkDestroyBuffer(gpu.device, buffer.handle, NULL);
    vkFreeMemory(gpu.device, buffer.memory, NULL);
}

static inline void destroy_queue(struct gpu gpu)
{
    vkDestroyFence(gpu.device, gpu.fence, NULL);
    vkDestroyCommandPool(gpu.device, gpu.pool, NULL);
    vkDestroyDevice(gpu.device, NULL);
}
