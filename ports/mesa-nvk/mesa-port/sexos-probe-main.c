// SPDX-License-Identifier: MIT
#include "sexos-enumerate.h"
#include "runtime.h"
#include <vulkan/vulkan.h>
#include <errno.h>
#include <stdlib.h>
#include <sched.h>

extern PFN_vkVoidFunction vk_icdGetInstanceProcAddr(VkInstance, const char *);

static int parse_argument(const char *text, uint64_t *value)
{
    if (*text < '0' || *text > '9')
        return 0;
    char *end;
    errno = 0;
    *value = strtoull(text, &end, 10);
    return !errno && !*end;
}

static int pump(void *context)
{
    struct sexos_nvk_dispatcher *d = context;
    struct sexos_nvk_message message;
    switch (sexos_nvk_runtime_poll(d, d->owner, &message)) {
    case SEXOS_NVK_PUMP_HANDLED: return 1;
    case SEXOS_NVK_PUMP_EMPTY: return sched_yield() == 0;
    default: return 0; /* This dedicated probe has no other consumers. */
    }
}

/* The launcher supplies the owning task ID and its granted GPU endpoint slot. */
int main(int argc, char **argv)
{
    uint64_t owner, slot;
    if (argc != 3 || !parse_argument(argv[1], &owner) || !owner ||
        owner > UINT32_MAX || !parse_argument(argv[2], &slot))
        return 2;
    struct sexos_nvk_dispatcher dispatcher = {0};
    if (!sexos_nvk_dispatcher_init(&dispatcher, (uint32_t)owner, slot))
        return 3;
    struct nvk_sexos_inbox inbox = {&dispatcher, (uint32_t)owner, pump, &dispatcher};
    nvk_sexos_set_inbox(&inbox);
    PFN_vkCreateInstance create = (PFN_vkCreateInstance)
        vk_icdGetInstanceProcAddr(VK_NULL_HANDLE, "vkCreateInstance");
    VkInstanceCreateInfo info = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    VkInstance instance;
    if (!create || create(&info, NULL, &instance) != VK_SUCCESS)
        return 4;
    PFN_vkEnumeratePhysicalDevices enumerate = (PFN_vkEnumeratePhysicalDevices)
        vk_icdGetInstanceProcAddr(instance, "vkEnumeratePhysicalDevices");
    PFN_vkDestroyInstance destroy = (PFN_vkDestroyInstance)
        vk_icdGetInstanceProcAddr(instance, "vkDestroyInstance");
    uint32_t count = UINT32_MAX;
    VkResult result = enumerate ? enumerate(instance, &count, NULL) : VK_ERROR_INITIALIZATION_FAILED;
    if (destroy)
        destroy(instance, NULL);
    nvk_sexos_set_inbox(NULL);
    return result == VK_SUCCESS && count == 0 && destroy ? 0 : 5;
}
