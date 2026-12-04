# SPDX-License-Identifier: MIT
TARGET_CC ?= clang
TARGET_AR ?= llvm-ar
HOST_CC ?= cc
OUT ?= build
WARN = -std=c11 -Wall -Wextra -Werror
TARGET_FLAGS = --target=x86_64-unknown-none-elf -ffreestanding -fno-stack-protector -mno-red-zone -mgeneral-regs-only -O2

all: $(OUT)/libsexos_nvk_discovery.a

$(OUT):
	mkdir -p $@

$(OUT)/%.o: %.c identity.h | $(OUT)
	$(TARGET_CC) $(WARN) $(TARGET_FLAGS) -c $< -o $@

$(OUT)/libsexos_nvk_discovery.a: $(OUT)/identity.o $(OUT)/request.o
	$(TARGET_AR) rcs $@ $^

$(OUT)/test_identity: test_identity.c identity.c identity.h | $(OUT)
	$(HOST_CC) $(WARN) test_identity.c identity.c -o $@

check: all $(OUT)/test_identity
	$(OUT)/test_identity

.PHONY: all check
