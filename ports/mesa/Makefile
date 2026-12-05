# SPDX-License-Identifier: MIT
# Host checks for the SexOS side of the Mesa port.
CC ?= cc
OUT ?= /tmp/sexos-mesa-check
check:
	mkdir -p $(OUT)
	$(CC) -std=c11 -Wall -Wextra -Werror -O1 winsys/test_ring.c -o $(OUT)/test_ring
	$(OUT)/test_ring
.PHONY: check
