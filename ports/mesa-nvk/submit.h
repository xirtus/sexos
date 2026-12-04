// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_SUBMIT_H
#define SEXOS_NVK_SUBMIT_H
#include <stdint.h>

/* One outstanding request per PD inbox. Requests and the context handle are
 * private to the creating task. The return value reports enqueue status. */
uint64_t sexos_nvk_create_fixture_context(uint64_t slot);
uint64_t sexos_nvk_dispatch_add_one(uint64_t slot, uint64_t context);
uint64_t sexos_nvk_poll_fixture_point(uint64_t slot, uint64_t context);

enum sexos_nvk_fixture_reply_kind {
    SEXOS_NVK_FIXTURE_CREATE, SEXOS_NVK_FIXTURE_DISPATCH, SEXOS_NVK_FIXTURE_POLL
};
enum sexos_nvk_fixture_result {
    SEXOS_NVK_FIXTURE_UNRELATED, SEXOS_NVK_FIXTURE_INVALID,
    SEXOS_NVK_FIXTURE_UNAVAILABLE, SEXOS_NVK_FIXTURE_BUSY,
    SEXOS_NVK_FIXTURE_LOST, SEXOS_NVK_FIXTURE_PROTOCOL_ERROR,
    SEXOS_NVK_FIXTURE_CONTEXT, SEXOS_NVK_FIXTURE_ACCEPTED,
    SEXOS_NVK_FIXTURE_PENDING, SEXOS_NVK_FIXTURE_COMPLETE
};

/* Pass a non-null context pointer for CREATE only. Dispatch acceptance and
 * successful polling both carry point 1, with distinct result codes. */
enum sexos_nvk_fixture_result sexos_nvk_fixture_reply(
    uint64_t type, uint32_t sender, uint64_t value,
    enum sexos_nvk_fixture_reply_kind kind, uint64_t *context);
#endif
