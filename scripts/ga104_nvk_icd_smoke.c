/* GPU-less ABI smoke for the combined Mesa NVK recorder. */
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <vulkan/vulkan.h>

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc != 2) {
        fprintf(stderr, "usage: %s /absolute/path/to/libvulkan_nouveau.so\n", argv[0]);
        return 2;
    }

    void *icd = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!icd) {
        fprintf(stderr, "ICD RTLD_NOW failed: %s\n", dlerror());
        return 1;
    }
    VkResult (*negotiate)(uint32_t *) =
        (VkResult (*)(uint32_t *))dlsym(icd, "vk_icdNegotiateLoaderICDInterfaceVersion");
    PFN_vkGetInstanceProcAddr get_proc =
        (PFN_vkGetInstanceProcAddr)dlsym(icd, "vk_icdGetInstanceProcAddr");
    uint32_t interface = 7;
    if (!negotiate || !get_proc || negotiate(&interface) != VK_SUCCESS ||
        interface < 5) {
        fprintf(stderr, "ICD interface negotiation failed\n");
        return 1;
    }
    printf("ICD RTLD_NOW=PASS interface=%u\n", interface);

    PFN_vkCreateInstance create_icd =
        (PFN_vkCreateInstance)get_proc(VK_NULL_HANDLE, "vkCreateInstance");
    if (!create_icd) {
        fprintf(stderr, "ICD vkCreateInstance unresolved\n");
        return 1;
    }
    VkInstanceCreateInfo create = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    VkInstance instance = VK_NULL_HANDLE;
    VkResult result = create_icd(&create, NULL, &instance);
    printf("ICD vkCreateInstance=%d\n", result);
    if (result != VK_SUCCESS || instance == VK_NULL_HANDLE)
        return 1;

    PFN_vkEnumeratePhysicalDevices enumerate_icd =
        (PFN_vkEnumeratePhysicalDevices)get_proc(instance, "vkEnumeratePhysicalDevices");
    PFN_vkDestroyInstance destroy_icd =
        (PFN_vkDestroyInstance)get_proc(instance, "vkDestroyInstance");
    if (!enumerate_icd || !destroy_icd) {
        fprintf(stderr, "ICD instance procedures unresolved\n");
        return 1;
    }
    uint32_t icd_count = 0;
    result = enumerate_icd(instance, &icd_count, NULL);
    printf("ICD vkEnumeratePhysicalDevices=%d count=%u\n", result, icd_count);
    destroy_icd(instance, NULL);
    if (result != VK_SUCCESS || icd_count != 0)
        return 1;

    instance = VK_NULL_HANDLE;
    result = vkCreateInstance(&create, NULL, &instance);
    printf("loader vkCreateInstance=%d\n", result);
    if (result != VK_SUCCESS || instance == VK_NULL_HANDLE)
        return 1;
    uint32_t loader_count = 0;
    result = vkEnumeratePhysicalDevices(instance, &loader_count, NULL);
    printf("loader vkEnumeratePhysicalDevices=%d count=%u\n", result, loader_count);
    vkDestroyInstance(instance, NULL);
    /* Loader versions may report zero devices with either result. */
    if ((result != VK_ERROR_INITIALIZATION_FAILED && result != VK_SUCCESS) ||
        loader_count != 0)
        return 1;

    dlclose(icd);
    return 0;
}
