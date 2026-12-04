/* SPDX-License-Identifier: GPL-3.0-only */
/* The Vulkan half of SDL_sexosvulkan.c, kept apart because SDL's internal headers
 * declare stand-in Vulkan types when SDL is built without its own Vulkan loader.
 * Only Khronos's headers and vulkan_sexos.h here. */
#define VK_NO_PROTOTYPES
#include "video/khronos/vulkan/vulkan.h"
#include "vulkan/vulkan_sexos.h"
#include <string.h>

#include "sexos_vulkan_wsi.h"

/* The driver linked into the program, if any (programs have no dlopen). */
extern PFN_vkVoidFunction vkGetInstanceProcAddr(VkInstance instance, const char *name) __attribute__((weak));

int sexos_vk_find(void **gipa, void **enumerate)
{
    PFN_vkEnumerateInstanceExtensionProperties e;
    VkExtensionProperties props[64];
    uint32_t count = sizeof(props) / sizeof(props[0]), i;
    int found = 0;
    if (!vkGetInstanceProcAddr) {
        return SEXOS_VK_NO_DRIVER;
    }
    e = (PFN_vkEnumerateInstanceExtensionProperties)vkGetInstanceProcAddr(VK_NULL_HANDLE, "vkEnumerateInstanceExtensionProperties");
    if (!e || e(NULL, &count, props) < 0) {
        return SEXOS_VK_NO_LIST;
    }
    for (i = 0; i < count; ++i) {
        if (strcmp(props[i].extensionName, VK_KHR_SURFACE_EXTENSION_NAME) == 0 ||
            strcmp(props[i].extensionName, VK_SEXOS_SURFACE_EXTENSION_NAME) == 0) {
            ++found;
        }
    }
    if (found < 2) {
        return SEXOS_VK_NO_SURFACE;
    }
    *gipa = (void *)vkGetInstanceProcAddr;
    *enumerate = (void *)e;
    return 0;
}

int sexos_vk_create_surface(void *gipa, void *instance, uint64_t window_surface, void *out)
{
    PFN_vkCreateSexosSurfaceSEXOS create = (PFN_vkCreateSexosSurfaceSEXOS)((PFN_vkGetInstanceProcAddr)gipa)((VkInstance)instance, "vkCreateSexosSurfaceSEXOS");
    VkSexosSurfaceCreateInfoSEXOS info;
    if (!create) {
        return SEXOS_VK_NOT_ENABLED;
    }
    memset(&info, 0, sizeof(info));
    info.sType = VK_STRUCTURE_TYPE_SEXOS_SURFACE_CREATE_INFO_SEXOS;
    info.surface = window_surface;
    return (int)create((VkInstance)instance, &info, NULL, (VkSurfaceKHR *)out);
}
