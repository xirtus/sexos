/* SPDX-License-Identifier: MIT */
#include <stdio.h>

int sexos_export_ga104_add_one(const char *, const char *, const char *, const char *);

int
main(int argc, char **argv)
{
   if (argc != 5) {
      fprintf(stderr, "usage: %s INPUT CODE HEADER ASM\n", argv[0]);
      return 1;
   }
   if (sexos_export_ga104_add_one(argv[1], argv[2], argv[3], argv[4])) {
      fputs("GA104 shader export failed\n", stderr);
      return 1;
   }
   return 0;
}
