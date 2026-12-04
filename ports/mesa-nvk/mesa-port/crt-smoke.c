// SPDX-License-Identifier: MIT
#include <stdint.h>
#include <stdlib.h>

static volatile unsigned initialized;
static volatile unsigned __int128 numerator = ((unsigned __int128)1 << 100);
static volatile unsigned __int128 denominator = ((unsigned __int128)1 << 99);

__attribute__((constructor))
static void initialize(void)
{
    initialized = 1;
}

int main(int argc, char **argv)
{
    uint64_t *memory = calloc(1, sizeof(*memory));
    if (!memory || !initialized || argc < 1 || !argv[0])
        return 1;
    *memory = (uint64_t)(numerator / denominator);
    int status = *memory != 2;
    free(memory);
    return status;
}
