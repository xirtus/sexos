// SPDX-License-Identifier: MIT
#define _GNU_SOURCE 1
#include <assert.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int pilot_asprintf(char **out, const char *fmt, ...);

// Exercise the caller-visible failure contract without exhausting host RAM.
int pilot_vasprintf(char **out, const char *fmt, va_list args)
{
    if (strcmp(fmt, "forced failure") == 0)
        return -1;
    return vasprintf(out, fmt, args);
}

int main(void)
{
    char *s = NULL;
    assert(pilot_asprintf(&s, "%s/%u:%x", "mesa", 42u, 0x174u) == 11);
    assert(s && strcmp(s, "mesa/42:174") == 0);
    free(s);
    assert(pilot_asprintf(&s, "%s", "") == 0);
    assert(s && s[0] == '\0');
    free(s);
    s = (char *)"sentinel";
    assert(pilot_asprintf(&s, "forced failure") == -1 && !s);
    return 0;
}
