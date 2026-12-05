// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_DISPATCHER_H
#define SEXOS_NVK_DISPATCHER_H
#include "bound_memory.h"
#include "identity.h"
#include "memory_pool.h"
#include "submit.h"

enum sexos_nvk_route {
    SEXOS_NVK_ROUTE_IDLE, SEXOS_NVK_ROUTE_QUERY, SEXOS_NVK_ROUTE_MEMORY,
    SEXOS_NVK_ROUTE_CREATE, SEXOS_NVK_ROUTE_DISPATCH, SEXOS_NVK_ROUTE_POLL
};
enum sexos_nvk_send_result {
    SEXOS_NVK_SENT, SEXOS_NVK_OCCUPIED, SEXOS_NVK_RETRY, SEXOS_NVK_DENIED
};

/* One zero-initialized dispatcher per clean domain inbox. Owner task alone
 * mutates it. Callers supply their trusted runtime task ID. */
struct sexos_nvk_dispatcher {
    uint32_t owner;
    uint64_t slot, epoch, observed_epoch, context, enqueue_status;
    enum sexos_nvk_route pending;
    struct sexos_nvk_query query;
    enum sexos_nvk_query_status query_status;
    struct sexos_nvk_bound_memory memory;
    struct sexos_nvk_memory_object object;
    struct sexos_nvk_memory_pool pool;
    enum sexos_nvk_fixture_result fixture;
    int lost;
};

int sexos_nvk_dispatcher_init(struct sexos_nvk_dispatcher *d, uint32_t owner,
    uint64_t slot);
enum sexos_nvk_send_result sexos_nvk_dispatcher_send(
    struct sexos_nvk_dispatcher *d, uint32_t task, enum sexos_nvk_route route);
int sexos_nvk_dispatcher_receive(struct sexos_nvk_dispatcher *d, uint32_t task,
    uint64_t type, uint32_t sender, uint64_t word);
/* Report an independently observed current service epoch, or zero for loss. */
void sexos_nvk_dispatcher_observe_epoch(struct sexos_nvk_dispatcher *d,
    uint32_t task, uint64_t epoch);
#endif
