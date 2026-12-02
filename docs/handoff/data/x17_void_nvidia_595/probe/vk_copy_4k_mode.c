// One 4096-byte Vulkan buffer copy for comparing NVIDIA and NVK on the x17.
// Build: cc -O2 -Wall -Wextra vk_copy_4k.c -lvulkan -o vk_copy_4k
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define N 4096
#define CHECK(x) do { VkResult r_ = (x); if (r_ != VK_SUCCESS) { \
    fprintf(stderr, "%s: VkResult %d\n", #x, r_); goto fail; } } while (0)

static uint64_t fnv(const uint8_t *p, size_t n) {
    uint64_t h = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < n; ++i) { h ^= p[i]; h *= UINT64_C(1099511628211); }
    return h;
}

static void uuid(const uint8_t *p) {
    for (unsigned i = 0; i < VK_UUID_SIZE; ++i) printf("%02x", p[i]);
}

static int buffer(VkDevice dev, VkPhysicalDeviceMemoryProperties *mp,
                  VkBuffer *out, VkDeviceMemory *mem) {
    VkBufferCreateInfo bi = { .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = N, .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE };
    VkMemoryRequirements req;
    *out = VK_NULL_HANDLE; *mem = VK_NULL_HANDLE;
    if (vkCreateBuffer(dev, &bi, NULL, out) != VK_SUCCESS) return -1;
    vkGetBufferMemoryRequirements(dev, *out, &req);
    uint32_t type = UINT32_MAX;
    for (uint32_t i = 0; i < mp->memoryTypeCount; ++i)
        if ((req.memoryTypeBits & (1u << i)) &&
            (mp->memoryTypes[i].propertyFlags & (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
              VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)) ==
             (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)) {
            type = i; break;
        }
    if (type == UINT32_MAX) return -2;
    VkMemoryAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = req.size, .memoryTypeIndex = type };
    if (vkAllocateMemory(dev, &ai, NULL, mem) != VK_SUCCESS) return -3;
    if (vkBindBufferMemory(dev, *out, *mem, 0) != VK_SUCCESS) return -4;
    return 0;
}

int main(int argc, char **argv) {
    int no_copy = argc == 2 && strcmp(argv[1], "--no-copy") == 0;
    if (argc > 1 && !no_copy) { fprintf(stderr, "Usage: %s [--no-copy]\n", argv[0]); return 2; }
    VkInstance inst = VK_NULL_HANDLE;
    VkDevice dev = VK_NULL_HANDLE;
    VkBuffer src = VK_NULL_HANDLE, dst = VK_NULL_HANDLE;
    VkDeviceMemory sm = VK_NULL_HANDLE, dm = VK_NULL_HANDLE;
    VkCommandPool pool = VK_NULL_HANDLE;
    VkFence fence = VK_NULL_HANDLE;
    void *map = NULL;
    int success = 0;
    uint8_t expected[N], initial[N];
    memset(initial, 0xa5, N);
    for (size_t i = 0; i < N; ++i) expected[i] = (uint8_t)((i * 37u + 11u) & 255u);
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "x17-copy-oracle", .apiVersion = VK_API_VERSION_1_1 };
    VkInstanceCreateInfo ii = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app };
    CHECK(vkCreateInstance(&ii, NULL, &inst));
    uint32_t count = 0;
    CHECK(vkEnumeratePhysicalDevices(inst, &count, NULL));
    if (!count) { fprintf(stderr, "No Vulkan device\n"); goto fail; }
    VkPhysicalDevice *phys = calloc(count, sizeof(*phys));
    if (!phys) goto fail;
    CHECK(vkEnumeratePhysicalDevices(inst, &count, phys));
    VkPhysicalDevice gpu = VK_NULL_HANDLE;
    VkPhysicalDeviceProperties p;
    for (uint32_t i = 0; i < count; ++i) {
        vkGetPhysicalDeviceProperties(phys[i], &p);
        if (p.vendorID == 0x10de && p.deviceID == 0x24dd) { gpu = phys[i]; break; }
    }
    free(phys);
    if (!gpu) { fprintf(stderr, "x17 RTX 3070 (10de:24dd) absent\n"); goto fail; }
    VkPhysicalDeviceIDProperties ids = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES };
    VkPhysicalDeviceDriverProperties dp = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
        .pNext = &ids };
    VkPhysicalDeviceProperties2 p2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
        .pNext = &dp };
    vkGetPhysicalDeviceProperties2(gpu, &p2);
    printf("gpu=%s vendor=%04x device=%04x driverID=%u driverName=%s driverInfo=%s\n",
           p2.properties.deviceName, p2.properties.vendorID, p2.properties.deviceID,
           dp.driverID, dp.driverName, dp.driverInfo);
    printf("deviceUUID="); uuid(ids.deviceUUID);
    printf(" driverUUID="); uuid(ids.driverUUID); putchar('\n');
    uint32_t nf = 0, q = UINT32_MAX;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &nf, NULL);
    VkQueueFamilyProperties *families = calloc(nf, sizeof(*families));
    if (!families) goto fail;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &nf, families);
    for (uint32_t i = 0; i < nf; ++i)
        if (families[i].queueCount && (families[i].queueFlags & VK_QUEUE_TRANSFER_BIT)) {
            q = i; break;
        }
    free(families);
    if (q == UINT32_MAX) { fprintf(stderr, "No transfer queue\n"); goto fail; }
    float priority = 1.0f;
    VkDeviceQueueCreateInfo qi = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = q, .queueCount = 1, .pQueuePriorities = &priority };
    VkDeviceCreateInfo di = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &qi };
    CHECK(vkCreateDevice(gpu, &di, NULL, &dev));
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(gpu, &mp);
    if (buffer(dev, &mp, &src, &sm) || buffer(dev, &mp, &dst, &dm)) {
        fprintf(stderr, "Host-coherent buffer setup failed\n"); goto fail;
    }
    CHECK(vkMapMemory(dev, sm, 0, N, 0, &map));
    memcpy(map, expected, N); vkUnmapMemory(dev, sm); map = NULL;
    CHECK(vkMapMemory(dev, dm, 0, N, 0, &map));
    memset(map, 0xa5, N); vkUnmapMemory(dev, dm); map = NULL;
    VkCommandPoolCreateInfo pi = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .queueFamilyIndex = q };
    CHECK(vkCreateCommandPool(dev, &pi, NULL, &pool));
    VkCommandBuffer cmd;
    VkCommandBufferAllocateInfo ca = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    CHECK(vkAllocateCommandBuffers(dev, &ca, &cmd));
    VkCommandBufferBeginInfo cb = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT };
    CHECK(vkBeginCommandBuffer(cmd, &cb));
    VkBufferCopy region = { .size = N };
    if (!no_copy) vkCmdCopyBuffer(cmd, src, dst, 1, &region);
    CHECK(vkEndCommandBuffer(cmd));
    VkQueue queue; vkGetDeviceQueue(dev, q, 0, &queue);
    VkFenceCreateInfo fi = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    CHECK(vkCreateFence(dev, &fi, NULL, &fence));
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .commandBufferCount = 1, .pCommandBuffers = &cmd };
    CHECK(vkQueueSubmit(queue, 1, &si, fence));
    CHECK(vkWaitForFences(dev, 1, &fence, VK_TRUE, UINT64_C(5000000000)));
    CHECK(vkMapMemory(dev, dm, 0, N, 0, &map));
    const uint8_t *want = no_copy ? initial : expected;
    printf("mode=%s submitted_copy_bytes=%u expected_fnv64=%016llx actual_fnv64=%016llx match=%s\n",
           no_copy ? "no-copy" : "copy", no_copy ? 0u : N,
           (unsigned long long)fnv(want, N),
           (unsigned long long)fnv(map, N),
           memcmp(map, want, N) == 0 ? "yes" : "no");
    success = memcmp(map, want, N) == 0;
fail:
    if (map) vkUnmapMemory(dev, dm);
    if (fence) vkDestroyFence(dev, fence, NULL);
    if (pool) vkDestroyCommandPool(dev, pool, NULL);
    if (src) vkDestroyBuffer(dev, src, NULL);
    if (dst) vkDestroyBuffer(dev, dst, NULL);
    if (sm) vkFreeMemory(dev, sm, NULL);
    if (dm) vkFreeMemory(dev, dm, NULL);
    if (dev) vkDestroyDevice(dev, NULL);
    if (inst) vkDestroyInstance(inst, NULL);
    return success ? 0 : 1;
}
