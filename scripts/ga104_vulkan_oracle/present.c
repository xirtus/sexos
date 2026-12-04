// SPDX-License-Identifier: GPL-3.0-only
#define SDL_MAIN_HANDLED
#include <SDL.h>
#include <SDL_vulkan.h>
#include "common.h"

static VkSurfaceFormatKHR choose_format(struct gpu gpu, VkSurfaceKHR surface)
{
    uint32_t count = 0;
    VK(vkGetPhysicalDeviceSurfaceFormatsKHR(gpu.physical, surface, &count, NULL));
    VkSurfaceFormatKHR *formats = calloc(count, sizeof(*formats));
    REQUIRE(count && formats);
    VK(vkGetPhysicalDeviceSurfaceFormatsKHR(gpu.physical, surface, &count, formats));
    VkSurfaceFormatKHR chosen = {VK_FORMAT_UNDEFINED, VK_COLOR_SPACE_SRGB_NONLINEAR_KHR};
    for (uint32_t i = 0; i < count; i++) {
        VkFormat format = formats[i].format;
        if (formats[i].colorSpace != VK_COLOR_SPACE_SRGB_NONLINEAR_KHR)
            continue;
        if (format == VK_FORMAT_R8G8B8A8_UNORM || format == VK_FORMAT_B8G8R8A8_UNORM) {
            chosen = formats[i];
            break;
        }
    }
    free(formats);
    REQUIRE(chosen.format != VK_FORMAT_UNDEFINED);
    return chosen;
}

static void transition(VkCommandBuffer command, VkImage image, VkImageLayout old_layout,
                       VkImageLayout new_layout, VkAccessFlags source, VkAccessFlags target,
                       VkPipelineStageFlags after)
{
    VkImageMemoryBarrier barrier = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        .srcAccessMask = source, .dstAccessMask = target, .oldLayout = old_layout,
        .newLayout = new_layout, .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
        .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = image,
        .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_TRANSFER_BIT, after, 0,
                         0, NULL, 0, NULL, 1, &barrier);
}

static VkSwapchainKHR frame(struct gpu gpu, VkSurfaceKHR surface, VkSurfaceFormatKHR format,
                            VkExtent2D extent, VkSwapchainKHR old, unsigned generation)
{
    VkSurfaceCapabilitiesKHR capabilities;
    VK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(gpu.physical, surface, &capabilities));
    VkImageUsageFlags usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    REQUIRE((capabilities.supportedUsageFlags & usage) == usage);
    REQUIRE(extent.width >= capabilities.minImageExtent.width &&
            extent.height >= capabilities.minImageExtent.height &&
            extent.width <= capabilities.maxImageExtent.width &&
            extent.height <= capabilities.maxImageExtent.height);
    REQUIRE(capabilities.currentExtent.width == UINT32_MAX ||
            (capabilities.currentExtent.width == extent.width &&
             capabilities.currentExtent.height == extent.height));
    VkCompositeAlphaFlagsKHR composite = capabilities.supportedCompositeAlpha;
    VkSwapchainCreateInfoKHR create = {.sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
        .surface = surface, .minImageCount = capabilities.minImageCount,
        .imageFormat = format.format, .imageColorSpace = format.colorSpace,
        .imageExtent = extent, .imageArrayLayers = 1, .imageUsage = usage,
        .imageSharingMode = VK_SHARING_MODE_EXCLUSIVE, .preTransform = capabilities.currentTransform,
        .compositeAlpha = composite & (0u - composite),
        .presentMode = VK_PRESENT_MODE_FIFO_KHR, .clipped = VK_TRUE, .oldSwapchain = old};
    VkSwapchainKHR swapchain;
    VK(vkCreateSwapchainKHR(gpu.device, &create, NULL, &swapchain));
    if (old)
        vkDestroySwapchainKHR(gpu.device, old, NULL);

    uint32_t count = 0;
    VK(vkGetSwapchainImagesKHR(gpu.device, swapchain, &count, NULL));
    VkImage *images = calloc(count, sizeof(*images));
    REQUIRE(count && images);
    VK(vkGetSwapchainImagesKHR(gpu.device, swapchain, &count, images));
    struct buffer output = make_buffer(gpu, "present-readback", 4, VK_BUFFER_USAGE_TRANSFER_DST_BIT,
                                       VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT);
    memset(output.map, 0xcc, 4);
    sync_cpu(gpu, output, 1);
    VkSemaphoreCreateInfo sem = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    VkSemaphore acquire, release;
    VK(vkCreateSemaphore(gpu.device, &sem, NULL, &acquire));
    VK(vkCreateSemaphore(gpu.device, &sem, NULL, &release));
    uint32_t index;
    uint64_t before_acquire = monotonic_ns();
    VkResult acquire_result = vkAcquireNextImageKHR(gpu.device, swapchain, WAIT_NS,
                                                    acquire, VK_NULL_HANDLE, &index);
    printf("seq=%u acquire=%d ns=%" PRIu64 "\n", generation, acquire_result, before_acquire);
    REQUIRE(acquire_result == VK_SUCCESS || acquire_result == VK_SUBOPTIMAL_KHR);
    REQUIRE(index < count);
    VkImage image = images[index];

    VK(vkResetFences(gpu.device, 1, &gpu.fence));
    VK(vkResetCommandBuffer(gpu.command, 0));
    VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    VK(vkBeginCommandBuffer(gpu.command, &begin));
    transition(gpu.command, image, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
               0, VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
    VkClearColorValue color = {.float32 = {generation == 1, generation == 2, 0, 1}};
    VkImageSubresourceRange range = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    vkCmdClearColorImage(gpu.command, image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &color, 1, &range);
    transition(gpu.command, image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
               VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_ACCESS_TRANSFER_WRITE_BIT,
               VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
    VkBufferImageCopy region = {.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
        .imageExtent = {1, 1, 1}};
    vkCmdCopyImageToBuffer(gpu.command, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                           output.handle, 1, &region);
    transition(gpu.command, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
               VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_ACCESS_TRANSFER_READ_BIT, 0,
               VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT);
    VkMemoryBarrier host = {.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    vkCmdPipelineBarrier(gpu.command, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                         0, 1, &host, 0, NULL, 0, NULL);
    VK(vkEndCommandBuffer(gpu.command));

    VkPipelineStageFlags wait = VK_PIPELINE_STAGE_TRANSFER_BIT;
    VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .waitSemaphoreCount = 1, .pWaitSemaphores = &acquire, .pWaitDstStageMask = &wait,
        .commandBufferCount = 1, .pCommandBuffers = &gpu.command,
        .signalSemaphoreCount = 1, .pSignalSemaphores = &release};
    printf("submit_seq=%u before_submit_ns=%" PRIu64 "\n", generation, monotonic_ns());
    VK(vkQueueSubmit(gpu.queue, 1, &submit, gpu.fence));
    VkPresentInfoKHR present = {.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
        .waitSemaphoreCount = 1, .pWaitSemaphores = &release,
        .swapchainCount = 1, .pSwapchains = &swapchain, .pImageIndices = &index};
    VkResult present_result = vkQueuePresentKHR(gpu.queue, &present);
    printf("seq=%u present=%d ns=%" PRIu64 " extent=%ux%u index=%u format=%d\n",
           generation, present_result, monotonic_ns(), extent.width, extent.height, index, format.format);
    REQUIRE(present_result == VK_SUCCESS || present_result == VK_SUBOPTIMAL_KHR);
    VK(vkWaitForFences(gpu.device, 1, &gpu.fence, VK_TRUE, WAIT_NS));
    printf("submit_seq=%u after_fence_ns=%" PRIu64 "\n", generation, monotonic_ns());
    printf("seq=%u fence=0 ns=%" PRIu64 "\n", generation, monotonic_ns());
    sync_cpu(gpu, output, 0);
    unsigned char rgba[4];
    memcpy(rgba, output.map, sizeof(rgba));
    if (format.format == VK_FORMAT_B8G8R8A8_UNORM) {
        unsigned char first = rgba[0];
        rgba[0] = rgba[2];
        rgba[2] = first;
    }
    char filename[32];
    snprintf(filename, sizeof(filename), "frame-%u.rgba", generation);
    write_output(filename, rgba, sizeof(rgba));
    REQUIRE(rgba[0] == (generation == 1 ? 255 : 0) &&
            rgba[1] == (generation == 2 ? 255 : 0) && rgba[2] == 0 && rgba[3] == 255);
    VK(vkQueueWaitIdle(gpu.queue));

    vkDestroySemaphore(gpu.device, release, NULL);
    vkDestroySemaphore(gpu.device, acquire, NULL);
    destroy_buffer(gpu, output);
    free(images);
    return swapchain;
}

static VkExtent2D resize(SDL_Window *window, struct gpu gpu, VkSurfaceKHR surface,
                          VkExtent2D previous)
{
    SDL_SetWindowSize(window, 96, 80);
    for (unsigned i = 0; i < 200; i++) {
        SDL_PumpEvents();
        int width, height;
        SDL_Vulkan_GetDrawableSize(window, &width, &height);
        VkSurfaceCapabilitiesKHR capabilities;
        VK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(gpu.physical, surface, &capabilities));
        if (width > 0 && height > 0 &&
            ((uint32_t)width != previous.width || (uint32_t)height != previous.height) &&
            (capabilities.currentExtent.width == UINT32_MAX ||
             (capabilities.currentExtent.width == (uint32_t)width &&
              capabilities.currentExtent.height == (uint32_t)height)))
            return (VkExtent2D){(uint32_t)width, (uint32_t)height};
        SDL_Delay(10);
    }
    fprintf(stderr, "SDL drawable resize timed out\n");
    exit(2);
}

int main(void)
{
    SDL_SetMainReady();
    REQUIRE(SDL_Init(SDL_INIT_VIDEO) == 0);
    REQUIRE(SDL_Vulkan_LoadLibrary(NULL) == 0);
    REQUIRE(SDL_Vulkan_GetVkGetInstanceProcAddr());
    SDL_Window *window = SDL_CreateWindow("GA104 Vulkan oracle", SDL_WINDOWPOS_CENTERED,
        SDL_WINDOWPOS_CENTERED, 64, 64, SDL_WINDOW_VULKAN | SDL_WINDOW_RESIZABLE);
    REQUIRE(window);
    printf("SDL_driver=%s\n", SDL_GetCurrentVideoDriver());
    unsigned count = 0;
    REQUIRE(SDL_Vulkan_GetInstanceExtensions(window, &count, NULL));
    const char **extensions = calloc(count, sizeof(*extensions));
    REQUIRE(count && extensions);
    REQUIRE(SDL_Vulkan_GetInstanceExtensions(window, &count, extensions));
    for (unsigned i = 0; i < count; i++)
        printf("SDL_extension=%s\n", extensions[i]);
    struct gpu gpu = open_instance(count, extensions);
    free(extensions);
    VkSurfaceKHR surface;
    REQUIRE(SDL_Vulkan_CreateSurface(window, gpu.instance, &surface));
    open_queue(&gpu, surface);
    VkSurfaceFormatKHR format = choose_format(gpu, surface);
    int width, height;
    SDL_Vulkan_GetDrawableSize(window, &width, &height);
    REQUIRE(width > 0 && height > 0);
    VkExtent2D extent = {(uint32_t)width, (uint32_t)height};
    VkSwapchainKHR swapchain = frame(gpu, surface, format, extent, VK_NULL_HANDLE, 1);
    extent = resize(window, gpu, surface, extent);
    swapchain = frame(gpu, surface, format, extent, swapchain, 2);
    vkDestroySwapchainKHR(gpu.device, swapchain, NULL);
    destroy_queue(gpu);
    vkDestroySurfaceKHR(gpu.instance, surface, NULL);
    vkDestroyInstance(gpu.instance, NULL);
    SDL_DestroyWindow(window);
    SDL_Vulkan_UnloadLibrary();
    SDL_Quit();
    return 0;
}
