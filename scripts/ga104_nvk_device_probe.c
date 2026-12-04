/* Query the loader-selected x17 NVK ICD without creating a device or queue. */
#include <stdio.h>
#include <stdlib.h>
#include <vulkan/vulkan.h>

int main(void)
{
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
        if (driver.driverID == VK_DRIVER_ID_MESA_NVK)
            status = 0;
    }

done:
    if (status)
        fprintf(stderr, "GA104M NVK probe failed (enumerate=%d count=%u)\n",
                result, count);
    free(devices);
    vkDestroyInstance(instance, NULL);
    return status;
}
