// x17 bounded staging -> DEVICE_LOCAL -> readback Vulkan experiment.
// Build: cc -O2 -Wall -Wextra vk_device_local_roundtrip_4k.c -lvulkan -o vk_device_local_roundtrip_4k
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define N 4096u
#define CHECK(call) do { VkResult r_ = (call); if (r_ != VK_SUCCESS) { \
    fprintf(stderr, "%s: VkResult %d\n", #call, r_); goto fail; } } while (0)

typedef struct {
    VkBuffer buffer;
    VkDeviceMemory memory;
    VkMemoryRequirements requirements;
    uint32_t type;
} Allocation;

static uint64_t fnv(const uint8_t *p, size_t n) {
    uint64_t h = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < n; ++i) { h ^= p[i]; h *= UINT64_C(1099511628211); }
    return h;
}

static void print_uuid(const uint8_t *p) {
    for (unsigned i = 0; i < VK_UUID_SIZE; ++i) printf("%02x", p[i]);
}

static int allocate(VkDevice dev, const VkPhysicalDeviceMemoryProperties *mp,
                    VkBufferUsageFlags usage, VkMemoryPropertyFlags required,
                    int device_local_heap, Allocation *a) {
    VkBufferCreateInfo bi = { .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = N, .usage = usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE };
    a->buffer = VK_NULL_HANDLE;
    a->memory = VK_NULL_HANDLE;
    a->type = UINT32_MAX;
    if (vkCreateBuffer(dev, &bi, NULL, &a->buffer) != VK_SUCCESS) return -1;
    vkGetBufferMemoryRequirements(dev, a->buffer, &a->requirements);
    // Prefer non-host-visible VRAM for the intermediate buffer, and system
    // memory for staging/readback. Record the actual type and heap regardless.
    for (int pass = 0; pass < 2 && a->type == UINT32_MAX; ++pass) {
        for (uint32_t i = 0; i < mp->memoryTypeCount; ++i) {
            if (!(a->requirements.memoryTypeBits & (1u << i))) continue;
            VkMemoryPropertyFlags flags = mp->memoryTypes[i].propertyFlags;
            uint32_t heap = mp->memoryTypes[i].heapIndex;
            if ((flags & required) != required) continue;
            if (device_local_heap && !(mp->memoryHeaps[heap].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT)) continue;
            if (pass == 0) {
                if (device_local_heap && (flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT)) continue;
                if (!device_local_heap && (flags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)) continue;
            }
            a->type = i;
            break;
        }
    }
    if (a->type == UINT32_MAX) return -2;
    VkMemoryAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = a->requirements.size, .memoryTypeIndex = a->type };
    if (vkAllocateMemory(dev, &ai, NULL, &a->memory) != VK_SUCCESS) return -3;
    if (vkBindBufferMemory(dev, a->buffer, a->memory, 0) != VK_SUCCESS) return -4;
    return 0;
}

static void memory_receipt(const char *name, const Allocation *a,
                           const VkPhysicalDeviceMemoryProperties *mp) {
    uint32_t heap = mp->memoryTypes[a->type].heapIndex;
    VkMemoryPropertyFlags flags = mp->memoryTypes[a->type].propertyFlags;
    printf("%s_memory_type=%u property_flags=0x%x heap_index=%u heap_flags=0x%x heap_size=%llu allocation_size=%llu host_visible=%s\n",
           name, a->type, flags, heap, mp->memoryHeaps[heap].flags,
           (unsigned long long)mp->memoryHeaps[heap].size,
           (unsigned long long)a->requirements.size,
           (flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) ? "yes" : "no");
}

int main(int argc, char **argv) {
    int no_copy = argc == 2 && strcmp(argv[1], "--no-copy") == 0;
    if (argc > 1 && !no_copy) {
        fprintf(stderr, "Usage: %s [--no-copy]\n", argv[0]);
        return 2;
    }
    VkInstance instance = VK_NULL_HANDLE;
    VkDevice device = VK_NULL_HANDLE;
    VkCommandPool pool = VK_NULL_HANDLE;
    VkFence fence = VK_NULL_HANDLE;
    Allocation src = {0}, mid = {0}, dst = {0};
    void *mapped = NULL;
    int success = 0;
    uint8_t expected[N], initial[N];
    memset(initial, 0xa5, N);
    for (unsigned i = 0; i < N; ++i) expected[i] = (uint8_t)((i * 37u + 11u) & 255u);
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "x17-device-local-roundtrip-4k", .apiVersion = VK_API_VERSION_1_1 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app };
    CHECK(vkCreateInstance(&ici, NULL, &instance));
    uint32_t count = 0;
    CHECK(vkEnumeratePhysicalDevices(instance, &count, NULL));
    if (!count) { fputs("No Vulkan physical device\n", stderr); goto fail; }
    VkPhysicalDevice *devices = calloc(count, sizeof(*devices));
    if (!devices) goto fail;
    VkResult enumerate = vkEnumeratePhysicalDevices(instance, &count, devices);
    VkPhysicalDevice gpu = VK_NULL_HANDLE;
    for (uint32_t i = 0; i < count && enumerate == VK_SUCCESS; ++i) {
        VkPhysicalDeviceProperties p;
        vkGetPhysicalDeviceProperties(devices[i], &p);
        if (p.vendorID == 0x10de && p.deviceID == 0x24dd) { gpu = devices[i]; break; }
    }
    free(devices);
    if (enumerate != VK_SUCCESS || !gpu) { fputs("x17 RTX 3070 (10de:24dd) absent\n", stderr); goto fail; }
    VkPhysicalDeviceIDProperties ids = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES };
    VkPhysicalDeviceDriverProperties dp = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
        .pNext = &ids };
    VkPhysicalDeviceProperties2 p2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
        .pNext = &dp };
    vkGetPhysicalDeviceProperties2(gpu, &p2);
    printf("gpu=%s vendor=%04x device=%04x driverID=%u driverName=%s driverInfo=%s\n",
           p2.properties.deviceName, p2.properties.vendorID, p2.properties.deviceID,
           dp.driverID, dp.driverName, dp.driverInfo);
    printf("deviceUUID="); print_uuid(ids.deviceUUID);
    printf(" driverUUID="); print_uuid(ids.driverUUID); putchar('\n');
    uint32_t nf = 0, family = UINT32_MAX;
    VkQueueFlags family_flags = 0;
    uint32_t family_queue_count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &nf, NULL);
    VkQueueFamilyProperties *families = calloc(nf, sizeof(*families));
    if (!families) goto fail;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &nf, families);
    for (uint32_t i = 0; i < nf; ++i)
        if (families[i].queueCount && (families[i].queueFlags & VK_QUEUE_TRANSFER_BIT)) {
            family = i;
            family_flags = families[i].queueFlags;
            family_queue_count = families[i].queueCount;
            break;
        }
    free(families);
    if (family == UINT32_MAX) { fputs("No Vulkan transfer queue\n", stderr); goto fail; }
    printf("queue_family=%u queue_flags=0x%x graphics=%s compute=%s transfer=%s queue_count=%u\n",
           family, family_flags,
           (family_flags & VK_QUEUE_GRAPHICS_BIT) ? "yes" : "no",
           (family_flags & VK_QUEUE_COMPUTE_BIT) ? "yes" : "no",
           (family_flags & VK_QUEUE_TRANSFER_BIT) ? "yes" : "no",
           family_queue_count);
    float priority = 1.0f;
    VkDeviceQueueCreateInfo qi = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority };
    VkDeviceCreateInfo dci = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &qi };
    CHECK(vkCreateDevice(gpu, &dci, NULL, &device));
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(gpu, &mp);
    if (allocate(device, &mp, VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
                 VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0, &src) ||
        allocate(device, &mp, VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
                 VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 1, &mid) ||
        allocate(device, &mp, VK_BUFFER_USAGE_TRANSFER_DST_BIT,
                 VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0, &dst)) {
        fputs("Buffer allocation/binding failed\n", stderr); goto fail;
    }
    memory_receipt("staging", &src, &mp);
    memory_receipt("device_local", &mid, &mp);
    memory_receipt("readback", &dst, &mp);
    uint32_t heap = mp.memoryTypes[mid.type].heapIndex;
    if (!(mp.memoryHeaps[heap].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT)) {
        fputs("Intermediate buffer is not on a DEVICE_LOCAL heap\n", stderr); goto fail;
    }
    CHECK(vkMapMemory(device, src.memory, 0, N, 0, &mapped));
    memcpy(mapped, expected, N);
    vkUnmapMemory(device, src.memory); mapped = NULL;
    CHECK(vkMapMemory(device, dst.memory, 0, N, 0, &mapped));
    memcpy(mapped, initial, N);
    vkUnmapMemory(device, dst.memory); mapped = NULL;
    VkCommandPoolCreateInfo pi = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .queueFamilyIndex = family };
    CHECK(vkCreateCommandPool(device, &pi, NULL, &pool));
    VkCommandBuffer cmd;
    VkCommandBufferAllocateInfo ca = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    CHECK(vkAllocateCommandBuffers(device, &ca, &cmd));
    VkCommandBufferBeginInfo cb = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT };
    CHECK(vkBeginCommandBuffer(cmd, &cb));
    VkBufferCopy region = { .size = N };
    if (!no_copy) vkCmdCopyBuffer(cmd, src.buffer, mid.buffer, 1, &region);
    VkBufferMemoryBarrier mid_barrier = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
        .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .buffer = mid.buffer,
        .offset = 0,
        .size = N
    };
    if (!no_copy) {
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                             0, 0, NULL, 1, &mid_barrier, 0, NULL);
        vkCmdCopyBuffer(cmd, mid.buffer, dst.buffer, 1, &region);
    }
    CHECK(vkEndCommandBuffer(cmd));
    VkQueue queue; vkGetDeviceQueue(device, family, 0, &queue);
    VkFenceCreateInfo fi = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    CHECK(vkCreateFence(device, &fi, NULL, &fence));
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .commandBufferCount = 1, .pCommandBuffers = &cmd };
    CHECK(vkQueueSubmit(queue, 1, &si, fence));
    VkResult fence_result = vkWaitForFences(device, 1, &fence, VK_TRUE, UINT64_C(5000000000));
    printf("fence_result=%d\n", fence_result);
    if (fence_result != VK_SUCCESS) goto fail;
    CHECK(vkMapMemory(device, dst.memory, 0, N, 0, &mapped));
    const uint8_t *want = no_copy ? initial : expected;
    uint64_t actual_hash = fnv(mapped, N);
    int equal = memcmp(mapped, want, N) == 0;
    printf("mode=%s copy_commands=%u bytes_each=%u expected_fnv64=%016llx actual_fnv64=%016llx full_byte_match=%s\n",
           no_copy ? "no-copy" : "copy", no_copy ? 0u : 2u, N,
           (unsigned long long)fnv(want, N),
           (unsigned long long)actual_hash, equal ? "yes" : "no");
    success = equal;
fail:
    if (mapped) vkUnmapMemory(device, dst.memory);
    if (fence) vkDestroyFence(device, fence, NULL);
    if (pool) vkDestroyCommandPool(device, pool, NULL);
    if (src.buffer) vkDestroyBuffer(device, src.buffer, NULL);
    if (mid.buffer) vkDestroyBuffer(device, mid.buffer, NULL);
    if (dst.buffer) vkDestroyBuffer(device, dst.buffer, NULL);
    if (src.memory) vkFreeMemory(device, src.memory, NULL);
    if (mid.memory) vkFreeMemory(device, mid.memory, NULL);
    if (dst.memory) vkFreeMemory(device, dst.memory, NULL);
    if (device) vkDestroyDevice(device, NULL);
    if (instance) vkDestroyInstance(instance, NULL);
    return success ? 0 : 1;
}
