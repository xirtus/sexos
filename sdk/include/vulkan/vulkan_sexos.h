/* SPDX-License-Identifier: GPL-2.0-or-later OR MIT */
#ifndef VULKAN_SEXOS_H_
#define VULKAN_SEXOS_H_ 1

/*
 * VK_SEXOS_surface: a Vulkan surface for a SexOS program window.
 *
 * The window is the program's own Shell surface (the id `sex_app::Window::surface`
 * returns). Presenting to it shows the image in that window, through Display, as
 * the window's pixels do now; it never writes another program's window. The
 * Vulkan driver (NVK over Satin, Codex's lane) owns how images reach Display.
 *
 * Programs have no dlopen: the driver is linked into the program, and it exports
 * `vkGetInstanceProcAddr`. SDL finds it through a weak reference
 * (crates/sex-sdl/c/SDL_sexosvulkan.c), so a program without a driver still links and
 * SDL_WINDOW_VULKAN fails with a clear error.
 *
 * Not registered with Khronos yet: the structure type sits in the enum range of
 * extension number 999999, far above every registered one. Change both here and in
 * the driver together if it is ever registered.
 */

#include "vulkan_core.h"

#ifdef __cplusplus
extern "C" {
#endif

#define VK_SEXOS_surface 1
#define VK_SEXOS_SURFACE_SPEC_VERSION 1
#define VK_SEXOS_SURFACE_EXTENSION_NAME "VK_SEXOS_surface"

/* 1000000000 + (999999 - 1) * 1000 */
#define VK_STRUCTURE_TYPE_SEXOS_SURFACE_CREATE_INFO_SEXOS ((VkStructureType)1999998000)

typedef VkFlags VkSexosSurfaceCreateFlagsSEXOS;

typedef struct VkSexosSurfaceCreateInfoSEXOS {
    VkStructureType sType;
    const void *pNext;
    VkSexosSurfaceCreateFlagsSEXOS flags;
    /* The program's Shell surface id. */
    uint64_t surface;
} VkSexosSurfaceCreateInfoSEXOS;

typedef VkResult (VKAPI_PTR *PFN_vkCreateSexosSurfaceSEXOS)(VkInstance instance,
    const VkSexosSurfaceCreateInfoSEXOS *pCreateInfo, const VkAllocationCallbacks *pAllocator, VkSurfaceKHR *pSurface);

#ifndef VK_NO_PROTOTYPES
VKAPI_ATTR VkResult VKAPI_CALL vkCreateSexosSurfaceSEXOS(VkInstance instance,
    const VkSexosSurfaceCreateInfoSEXOS *pCreateInfo, const VkAllocationCallbacks *pAllocator, VkSurfaceKHR *pSurface);
#endif

#ifdef __cplusplus
}
#endif

#endif
