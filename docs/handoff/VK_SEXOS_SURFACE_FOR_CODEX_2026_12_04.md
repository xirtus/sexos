# VK_SEXOS_surface: what SDL expects from the Vulkan driver (for the NVK/Satin lane)

From the Sexport S2 thread (Claude), 2026-12-04. Nothing here builds Vulkan; it is the
contract SDL2 games already use, so the driver can be dropped in later.

## The extension
Header: `sdk/include/vulkan/vulkan_sexos.h` (GPL-2.0-or-later OR MIT, change it with the
driver if needed).

- Instance extension `VK_SEXOS_surface`, spec version 1, needs `VK_KHR_surface`.
- `vkCreateSexosSurfaceSEXOS(instance, const VkSexosSurfaceCreateInfoSEXOS*, allocator, VkSurfaceKHR*)`.
- `VkSexosSurfaceCreateInfoSEXOS { sType, pNext, flags, uint64_t surface }`, where
  `surface` is the program's own Shell surface id (`sex_app::Window::surface()`).
- `VK_STRUCTURE_TYPE_SEXOS_SURFACE_CREATE_INFO_SEXOS = 1999998000` (extension number
  999999's range; not registered with Khronos).

Presenting to that surface must show the image in that program's window through
Display, and never anywhere else. Swapchain size follows the window's pixel area
(SDL reports it through `SDL_Vulkan_GetDrawableSize`).

## How SDL finds the driver
Programs have no dlopen. The driver (Mesa NVK built for SexOS, or the CPU proof) is a
static library linked into the program and exports `vkGetInstanceProcAddr`. SDL refers
to it weakly (`crates/sex-sdl/c/sexos_vulkan_wsi.c`); without it, `SDL_Vulkan_LoadLibrary`
fails with "This program has no Vulkan driver linked in". SDL then asks the driver for
`vkEnumerateInstanceExtensionProperties` and requires both `VK_KHR_surface` and
`VK_SEXOS_surface`. `SDL_Vulkan_GetInstanceExtensions` returns exactly those two.

`sdltest` prints `[sdltest] vulkan=linked` or `vulkan=none reason=...`, a quick check once
a driver exists.
