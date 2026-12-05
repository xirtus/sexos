// SPDX-License-Identifier: MIT
#include <stdbool.h>
#include <stdint.h>

bool os_get_page_size(uint64_t *size);
bool os_get_total_physical_memory(uint64_t *size);
bool os_get_available_system_memory(uint64_t *size);

int main(void)
{
    uint64_t size = 0;
    if (!os_get_page_size(&size) || size != 4096)
        return 1;
    size = UINT64_MAX;
    if (os_get_total_physical_memory(&size) || size != UINT64_MAX)
        return 2;
    return os_get_available_system_memory(&size) || size != UINT64_MAX;
}
