// SPDX-License-Identifier: MIT
#include "submit.h"
#include <assert.h>

int main(void)
{
    uint64_t context = 0;
    const uint64_t handle = UINT64_C(0x4e53000000000001);
    assert(sexos_nvk_fixture_reply(2, 53, handle, SEXOS_NVK_FIXTURE_CREATE, &context)
           == SEXOS_NVK_FIXTURE_UNRELATED);
    assert(sexos_nvk_fixture_reply(1, 52, handle, SEXOS_NVK_FIXTURE_CREATE, &context)
           == SEXOS_NVK_FIXTURE_UNRELATED);
    assert(sexos_nvk_fixture_reply(1, 53, handle - 1, SEXOS_NVK_FIXTURE_CREATE, &context)
           == SEXOS_NVK_FIXTURE_PROTOCOL_ERROR);
    assert(context == 0);
    assert(sexos_nvk_fixture_reply(1, 53, handle, SEXOS_NVK_FIXTURE_CREATE, &context)
           == SEXOS_NVK_FIXTURE_CONTEXT);
    assert(context == handle);
    assert(sexos_nvk_fixture_reply(1, 53, 1, SEXOS_NVK_FIXTURE_DISPATCH, 0)
           == SEXOS_NVK_FIXTURE_ACCEPTED);
    assert(sexos_nvk_fixture_reply(1, 53, 0, SEXOS_NVK_FIXTURE_DISPATCH, 0)
           == SEXOS_NVK_FIXTURE_PROTOCOL_ERROR);
    assert(sexos_nvk_fixture_reply(1, 53, 0, SEXOS_NVK_FIXTURE_POLL, 0)
           == SEXOS_NVK_FIXTURE_PENDING);
    assert(sexos_nvk_fixture_reply(1, 53, 1, SEXOS_NVK_FIXTURE_POLL, 0)
           == SEXOS_NVK_FIXTURE_COMPLETE);
    assert(sexos_nvk_fixture_reply(1, 53, 2, SEXOS_NVK_FIXTURE_POLL, 0)
           == SEXOS_NVK_FIXTURE_PROTOCOL_ERROR);
    assert(sexos_nvk_fixture_reply(1, 53, UINT64_MAX - 4, SEXOS_NVK_FIXTURE_POLL, 0)
           == SEXOS_NVK_FIXTURE_LOST);
    assert(sexos_nvk_fixture_reply(1, 53, UINT64_MAX - 2, SEXOS_NVK_FIXTURE_CREATE, &context)
           == SEXOS_NVK_FIXTURE_UNAVAILABLE);
    return 0;
}
