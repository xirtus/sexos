/* SPDX-License-Identifier: GPL-3.0-only */
#ifndef SEXOS_VULKAN_WSI_H
#define SEXOS_VULKAN_WSI_H
#include <stdint.h>

#define SEXOS_VK_NO_DRIVER 1
#define SEXOS_VK_NO_LIST 2
#define SEXOS_VK_NO_SURFACE 3
#define SEXOS_VK_NOT_ENABLED 4
#define SEXOS_VK_SURFACE_EXTENSION "VK_SEXOS_surface"

/* The linked driver's vkGetInstanceProcAddr and vkEnumerateInstanceExtensionProperties,
   or a SEXOS_VK_ error when there is none, or it lacks VK_KHR_surface / VK_SEXOS_surface. */
int sexos_vk_find(void **gipa, void **enumerate);
/* vkCreateSexosSurfaceSEXOS for this window: a VkResult (0 success), or SEXOS_VK_NOT_ENABLED.
   `out` points at a VkSurfaceKHR. */
int sexos_vk_create_surface(void *gipa, void *instance, uint64_t window_surface, void *out);
#endif
