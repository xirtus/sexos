# SPDX-License-Identifier: MIT
# Host checks for the SexOS side of the Mesa port.
CC ?= cc
OUT ?= /tmp/sexos-mesa-check
CFLAGS = -std=c11 -D_ISOC11_SOURCE -Wall -Wextra -Werror -O1 -g $(SANITIZE)
check:
	mkdir -p $(OUT)
	$(CC) $(CFLAGS) winsys/test_ring.c -o $(OUT)/test_ring
	$(OUT)/test_ring
	$(CC) $(CFLAGS) winsys/test_mem.c winsys/sexos_nvk_mem.c -o $(OUT)/test_mem
	$(OUT)/test_mem
	$(CC) $(CFLAGS) winsys/test_sync.c winsys/sexos_nvk_sync.c -o $(OUT)/test_sync
	$(OUT)/test_sync
	$(CC) $(CFLAGS) winsys/test_ctx.c winsys/sexos_nvk_ctx.c winsys/sexos_nvk_sync.c winsys/sexos_nvk_mem.c -o $(OUT)/test_ctx
	$(OUT)/test_ctx
.PHONY: check
