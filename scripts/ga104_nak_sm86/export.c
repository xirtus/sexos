/* SPDX-License-Identifier: MIT */
#include <stdio.h>

int sexos_export_ga104_add_one(const char *input, const char *code_path,
                            const char *header_path, const char *asm_path,
                            const char *qmd_path, const char *root_path,
                            const char *set_path);

int
main(int argc, char **argv)
{
   if (argc != 5) {
      fprintf(stderr, "usage: %s INPUT CODE HEADER ASM\n", argv[0]);
      return 1;
   }
   if (sexos_export_ga104_add_one(argv[1], argv[2], argv[3], argv[4],
                                "output/compute_add_one.nak-qmd.bin",
                                "output/compute_add_one.nvk-root.bin",
                                "output/compute_add_one.nvk-set0.bin")) {
      fputs("GA104 shader export failed\n", stderr);
      return 1;
   }
   return 0;
}
