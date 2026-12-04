/* Query the loader-selected x17 NVK ICD without creating a device or queue. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

/* Sexport S3 inputs. Presentation itself needs a real SDL surface. */
static void report_launcher_features(VkPhysicalDevice device)
{
    VkPhysicalDeviceVulkan12Features features12 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
    };
    VkPhysicalDeviceFeatures2 features = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        .pNext = &features12,
    };
    vkGetPhysicalDeviceFeatures2(device, &features);
    printf("descriptorIndexing=%u runtimeDescriptorArray=%u\n",
           features12.descriptorIndexing, features12.runtimeDescriptorArray);

    uint32_t count = 0;
    VkResult result = vkEnumerateDeviceExtensionProperties(device, NULL, &count, NULL);
    if (result != VK_SUCCESS || !count) {
        printf("swapchain=%s\n", result == VK_SUCCESS ? "0" : "unknown");
        return;
    }
    VkExtensionProperties *extensions = calloc(count, sizeof(*extensions));
    if (!extensions) {
        puts("swapchain=unknown");
        return;
    }
    result = vkEnumerateDeviceExtensionProperties(device, NULL, &count, extensions);
    if (result == VK_SUCCESS) {
        int swapchain = 0;
        for (uint32_t i = 0; i < count; i++)
            if (!strcmp(extensions[i].extensionName, VK_KHR_SWAPCHAIN_EXTENSION_NAME))
                swapchain = 1;
        for (uint32_t i = 0; i < count; i++)
            printf("extension=%s spec=%u\n", extensions[i].extensionName, extensions[i].specVersion);
        printf("swapchain=%d\n", swapchain);
    } else {
        puts("swapchain=unknown");
    }
    free(extensions);
}

static void report_device_inventory(VkPhysicalDevice device)
{
    VkPhysicalDeviceMemoryProperties memory;
    vkGetPhysicalDeviceMemoryProperties(device, &memory);
    for (uint32_t i = 0; i < memory.memoryHeapCount; i++)
        printf("heap=%u size=%llu flags=%#x\n", i,
               (unsigned long long)memory.memoryHeaps[i].size, memory.memoryHeaps[i].flags);
    for (uint32_t i = 0; i < memory.memoryTypeCount; i++)
        printf("memory_type=%u heap=%u flags=%#x\n", i, memory.memoryTypes[i].heapIndex,
               memory.memoryTypes[i].propertyFlags);
    uint32_t count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(device, &count, NULL);
    VkQueueFamilyProperties *queues = calloc(count, sizeof(*queues));
    if (queues) {
        vkGetPhysicalDeviceQueueFamilyProperties(device, &count, queues);
        for (uint32_t i = 0; i < count; i++)
            printf("queue=%u count=%u flags=%#x timestamp_valid_bits=%u\n",
                   i, queues[i].queueCount, queues[i].queueFlags, queues[i].timestampValidBits);
        free(queues);
    }
}

int main(int argc, char **argv)
{
    VkDriverId expected = VK_DRIVER_ID_MESA_NVK;
    if (argc == 2 && !strcmp(argv[1], "--nvidia-reference")) {
        expected = VK_DRIVER_ID_NVIDIA_PROPRIETARY;
    } else if (argc != 1) {
        fprintf(stderr, "usage: %s [--nvidia-reference]\n", argv[0]);
        return 2;
    }
    VkApplicationInfo app = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .apiVersion = VK_API_VERSION_1_2,
    };
    VkInstanceCreateInfo create = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app,
    };
    VkInstance instance;
    VkResult result = vkCreateInstance(&create, NULL, &instance);
    if (result != VK_SUCCESS) {
        fprintf(stderr, "vkCreateInstance=%d\n", result);
        return 1;
    }

    int status = 1;
    uint32_t count = 0;
    VkPhysicalDevice *devices = NULL;
    result = vkEnumeratePhysicalDevices(instance, &count, NULL);
    if (result != VK_SUCCESS || count == 0)
        goto done;
    devices = calloc(count, sizeof(*devices));
    if (!devices)
        goto done;
    result = vkEnumeratePhysicalDevices(instance, &count, devices);
    if (result != VK_SUCCESS)
        goto done;

    for (uint32_t i = 0; i < count; i++) {
        VkPhysicalDeviceProperties props;
        vkGetPhysicalDeviceProperties(devices[i], &props);
        if (props.vendorID != 0x10de || props.deviceID != 0x24dd ||
            props.apiVersion < VK_API_VERSION_1_2)
            continue;
        VkPhysicalDeviceDriverProperties driver = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
        };
        VkPhysicalDeviceProperties2 props2 = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
            .pNext = &driver,
        };
        vkGetPhysicalDeviceProperties2(devices[i], &props2);
        printf("%04x:%04x driverID=%d driver=%s device=%s\n",
               props.vendorID, props.deviceID, driver.driverID,
               driver.driverName, props.deviceName);
        if (driver.driverID == expected) {
            printf("api=%u driverVersion=%u timestampPeriod=%g driverInfo=%s\n",
                   props.apiVersion, props.driverVersion, props.limits.timestampPeriod, driver.driverInfo);
            report_device_inventory(devices[i]);
            report_launcher_features(devices[i]);
            status = 0;
        }
    }

done:
    if (status)
        fprintf(stderr, "GA104M probe failed (expected driver ID=%d enumerate=%d count=%u)\n",
                expected, result, count);
    free(devices);
    vkDestroyInstance(instance, NULL);
    return status;
}
