// SPDX-License-Identifier: MIT
#define _BSD_SOURCE 1
#include <stdarg.h>
#include <stdio.h>

int asprintf(char **out, const char *format, ...)
{
    // Mesa's anonymous-file fallback checks this pointer after formatting.
    char *result = NULL;
    va_list args;
    va_start(args, format);
    int length = vasprintf(&result, format, args);
    va_end(args);
    *out = length < 0 ? NULL : result;
    return length;
}
