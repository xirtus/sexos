// SPDX-License-Identifier: MIT
#include <stdint.h>

int64_t os_time_get_nano(void);
void os_time_sleep(int64_t usecs);

int main(void)
{
    int64_t before = os_time_get_nano();
    os_time_sleep(1000);
    return os_time_get_nano() - before < 1000000;
}
