// SPDX-License-Identifier: MIT
#ifndef NVK_SEXOS_ENUMERATE_H
#define NVK_SEXOS_ENUMERATE_H
#include "dispatcher.h"

/* The caller's normal inbox pump must route messages through this dispatcher
 * and retain/dispatch unrelated messages. Return zero to interrupt the query.
 * Bind on the owner thread before Vulkan enumeration and clear before teardown.
 * Do not call back into the same VkInstance while its enumeration lock is held. */
struct nvk_sexos_inbox {
    struct sexos_nvk_dispatcher *dispatcher;
    uint32_t task;
    int (*pump)(void *);
    void *context;
};
void nvk_sexos_set_inbox(const struct nvk_sexos_inbox *inbox);
enum nvk_sexos_probe { NVK_SEXOS_ERROR, NVK_SEXOS_EMPTY, NVK_SEXOS_ELIGIBLE };
/* Read only a complete domain-owner snapshot. Clear output on any failure. */
int nvk_sexos_read_discovery(struct sexos_nvk_discovery *out);

enum nvk_sexos_probe nvk_sexos_probe_inbox(void);
#endif
