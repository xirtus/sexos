// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_RUNTIME_H
#define SEXOS_NVK_RUNTIME_H
#include "dispatcher.h"

struct sexos_nvk_message {
    uint64_t type, arg0, arg1, arg2;
    uint32_t sender_pd, sender_task;
};

enum sexos_nvk_pump_result {
    SEXOS_NVK_PUMP_DENIED, SEXOS_NVK_PUMP_EMPTY,
    SEXOS_NVK_PUMP_HANDLED, SEXOS_NVK_PUMP_FORWARD
};

/* Poll slot zero once from the owning task. FORWARD returns the entire
 * consumed unrelated message to the caller's normal domain dispatcher. */
enum sexos_nvk_pump_result sexos_nvk_runtime_poll(
    struct sexos_nvk_dispatcher *d, uint32_t task, struct sexos_nvk_message *out);

/* Starts the 4 KiB zero page used by NVK for null image descriptors.
 * On RETRY, memory initialization succeeded and the initial send failed.
 * Drive subsequent sends with ROUTE_MEMORY. Publish memory.va at BOUND. */
enum sexos_nvk_send_result sexos_nvk_zero_page_begin(
    struct sexos_nvk_dispatcher *d, uint32_t task);
#endif
