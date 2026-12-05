// SPDX-License-Identifier: MIT
#define _BSD_SOURCE 1
#include <stdint.h>
#include <stdio.h>
#include <string.h>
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
    char *formatted = NULL;
    int length = asprintf(&formatted, "%s/%u:%x", "mesa", 42u, 0x174u);
    if (length != 11 || !formatted || strcmp(formatted, "mesa/42:174") != 0)
        status = 1;
    free(formatted);
    free(memory);
    return status;
}
