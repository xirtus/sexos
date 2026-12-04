// SPDX-License-Identifier: MIT
#include "resource.h"
#include <assert.h>

int main(void)
{
    uint64_t handle = 0;
    const uint64_t issued = UINT64_C(0x100000001);
    assert(sexos_nvk_resource_reply(1, 52, issued, &handle) == SEXOS_NVK_RESOURCE_UNRELATED);
    assert(sexos_nvk_resource_reply(2, 53, issued, &handle) == SEXOS_NVK_RESOURCE_UNRELATED);
    assert(sexos_nvk_resource_reply(1, 53, 0, &handle) == SEXOS_NVK_RESOURCE_PROTOCOL_ERROR);
    assert(sexos_nvk_resource_reply(1, 53, issued + 1, &handle) == SEXOS_NVK_RESOURCE_PROTOCOL_ERROR);
    assert(sexos_nvk_resource_reply(1, 53, UINT64_MAX - 4, &handle) == SEXOS_NVK_RESOURCE_LOST);
    assert(handle == 0);
    assert(sexos_nvk_resource_reply(1, 53, issued, &handle) == SEXOS_NVK_RESOURCE_OK);
    assert(handle == issued);
    assert(sexos_nvk_resource_reply(1, 53, handle, 0) == SEXOS_NVK_RESOURCE_PROTOCOL_ERROR);
    assert(sexos_nvk_resource_reply(1, 53, 0, 0) == SEXOS_NVK_RESOURCE_OK);
}
