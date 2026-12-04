#define _POSIX_C_SOURCE 200809L
// SPDX-License-Identifier: GPL-3.0-only
#include "common.h"

int main(void)
{
    enum {SIZE = 4096};
    unsigned char input[SIZE];
    for (size_t i = 0; i < sizeof(input); i++)
        input[i] = (unsigned char)(0x3b ^ (i * 67u + i / 256u));
    write_output("initial.bin", input, sizeof(input));
    struct gpu gpu = open_instance(0, NULL);
    open_queue(&gpu, VK_NULL_HANDLE);
    struct buffer source = make_buffer(gpu, "source", SIZE, VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
                                       VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT);
    struct buffer device = make_buffer(gpu, "device-local", SIZE,
                                       VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
                                       VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    struct buffer output = make_buffer(gpu, "readback", SIZE, VK_BUFFER_USAGE_TRANSFER_DST_BIT,
                                       VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT);
    memcpy(source.map, input, SIZE);
    memset(output.map, 0xcc, SIZE);
    sync_cpu(gpu, source, 1);
    sync_cpu(gpu, output, 1);

    VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    VK(vkBeginCommandBuffer(gpu.command, &begin));
    VkBufferCopy region = {.size = SIZE};
    vkCmdCopyBuffer(gpu.command, source.handle, device.handle, 1, &region);
    VkMemoryBarrier barrier = {.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT};
    vkCmdPipelineBarrier(gpu.command, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                         0, 1, &barrier, 0, NULL, 0, NULL);
    vkCmdCopyBuffer(gpu.command, device.handle, output.handle, 1, &region);
    barrier.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    vkCmdPipelineBarrier(gpu.command, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                         0, 1, &barrier, 0, NULL, 0, NULL);
    VK(vkEndCommandBuffer(gpu.command));
    VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
        .pCommandBuffers = &gpu.command};
    printf("submit_seq=%u before_submit_ns=%" PRIu64 "\n", 1u, monotonic_ns());
    VK(vkQueueSubmit(gpu.queue, 1, &submit, gpu.fence));
    VK(vkWaitForFences(gpu.device, 1, &gpu.fence, VK_TRUE, WAIT_NS));
    printf("submit_seq=%u after_fence_ns=%" PRIu64 "\n", 1u, monotonic_ns());
    sync_cpu(gpu, output, 0);
    write_output("readback.bin", output.map, SIZE);
    REQUIRE(!memcmp(input, output.map, SIZE));
    puts("submit=1 fence=0 byte_match=4096");
    destroy_buffer(gpu, output);
    destroy_buffer(gpu, device);
    destroy_buffer(gpu, source);
    destroy_queue(gpu);
    vkDestroyInstance(gpu.instance, NULL);
    return 0;
}
