// SPDX-License-Identifier: MIT
#include "identity.h"
#include <assert.h>

int main(void)
{
    struct sexos_nvk_identity id = {0};
    uint64_t fixture = UINT64_C(0x9d74010010de24dd);
    assert(sexos_nvk_read_identity(1, 52, fixture, &id) == SEXOS_NVK_UNRELATED);
    assert(sexos_nvk_read_identity(2, 53, fixture, &id) == SEXOS_NVK_UNRELATED);
    assert(sexos_nvk_read_identity(1, 53, UINT64_MAX, &id) == SEXOS_NVK_PROTOCOL_ERROR);
    assert(sexos_nvk_read_identity(1, 53, 0, &id) == SEXOS_NVK_UNAVAILABLE);
    assert(id.chipset == 0);
    assert(sexos_nvk_read_identity(1, 53, fixture, &id) == SEXOS_NVK_OBSERVED);
    assert(id.vendor == 0x10de && id.device == 0x24dd && id.chipset == 0x174);
    assert(id.bus == 1 && id.slot == 0 && id.function == 0);
    fixture |= UINT64_C(0xab) << 32;
    assert(sexos_nvk_read_identity(1, 53, fixture, &id) == SEXOS_NVK_OBSERVED);
    assert(id.slot == 21 && id.function == 3);
}
