/* SPDX-License-Identifier: GPL-3.0-only */
/* SDL_Vulkan on SexOS: SDL_WINDOW_VULKAN windows, SDL_Vulkan_GetInstanceExtensions and
 * SDL_Vulkan_CreateSurface through VK_SEXOS_surface (sdk/include/vulkan/vulkan_sexos.h).
 *
 * Programs have no dlopen, so there is no loader library to open: the Vulkan driver
 * is linked into the program and exports vkGetInstanceProcAddr, which
 * sexos_vulkan_wsi.c refers to weakly. Without a driver the program still links, and
 * SDL_Vulkan_LoadLibrary (which SDL_CreateWindow calls for SDL_WINDOW_VULKAN) fails
 * with a clear error. */
#include "SDL_internal.h"
#include "video/SDL_sysvideo.h"

#include "sexos_shim.h"
#include "sexos_vulkan_wsi.h"

static const char *const extensions[] = { "VK_KHR_surface", SEXOS_VK_SURFACE_EXTENSION };

int SEXOS_Vulkan_LoadLibrary(_THIS, const char *path)
{
    void *gipa = NULL, *enumerate = NULL;
    if (path && *path) {
        return SDL_SetError("SexOS programs link their Vulkan driver; they cannot load %s", path);
    }
    switch (sexos_vk_find(&gipa, &enumerate)) {
    case 0: break;
    case SEXOS_VK_NO_DRIVER: return SDL_SetError("This program has no Vulkan driver linked in");
    case SEXOS_VK_NO_LIST: return SDL_SetError("The Vulkan driver did not list its instance extensions");
    default: return SDL_SetError("The Vulkan driver lacks VK_KHR_surface or " SEXOS_VK_SURFACE_EXTENSION);
    }
    _this->vulkan_config.vkGetInstanceProcAddr = gipa;
    _this->vulkan_config.vkEnumerateInstanceExtensionProperties = enumerate;
    SDL_strlcpy(_this->vulkan_config.loader_path, "linked", sizeof(_this->vulkan_config.loader_path));
    return 0;
}

void SEXOS_Vulkan_UnloadLibrary(_THIS)
{
    _this->vulkan_config.vkGetInstanceProcAddr = NULL;
    _this->vulkan_config.vkEnumerateInstanceExtensionProperties = NULL;
}

SDL_bool SEXOS_Vulkan_GetInstanceExtensions(_THIS, SDL_Window *window, unsigned *count, const char **names)
{
    unsigned n = SDL_arraysize(extensions), i;
    (void)window;
    if (!_this->vulkan_config.loader_loaded) {
        SDL_SetError("Vulkan is not loaded");
        return SDL_FALSE;
    }
    if (!names) {
        *count = n;
        return SDL_TRUE;
    }
    for (i = 0; i < n && i < *count; ++i) {
        names[i] = extensions[i];
    }
    if (*count < n) {
        *count = i;
        SDL_SetError("Output array for SDL_Vulkan_GetInstanceExtensions is too small");
        return SDL_FALSE;
    }
    *count = n;
    return SDL_TRUE;
}

SDL_bool SEXOS_Vulkan_CreateSurface(_THIS, SDL_Window *window, VkInstance instance, VkSurfaceKHR *surface)
{
    int r;
    (void)window;
    if (!_this->vulkan_config.loader_loaded || !_this->vulkan_config.vkGetInstanceProcAddr) {
        SDL_SetError("Vulkan is not loaded");
        return SDL_FALSE;
    }
    r = sexos_vk_create_surface((void *)_this->vulkan_config.vkGetInstanceProcAddr, instance, sex_sdl_window_surface(), surface);
    if (r == SEXOS_VK_NOT_ENABLED) {
        SDL_SetError(SEXOS_VK_SURFACE_EXTENSION " was not enabled on this instance");
        return SDL_FALSE;
    }
    if (r != 0) {
        SDL_SetError("vkCreateSexosSurfaceSEXOS failed: %d", r);
        return SDL_FALSE;
    }
    return SDL_TRUE;
}

void SEXOS_Vulkan_GetDrawableSize(_THIS, SDL_Window *window, int *w, int *h)
{
    (void)_this;
    (void)window;
    sex_sdl_window_size(w, h);
}
