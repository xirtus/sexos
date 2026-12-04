# SPDX-License-Identifier: MIT
TARGET_CC ?= clang
TARGET_AR ?= llvm-ar
HOST_CC ?= cc
OUT ?= build
WARN = -std=c11 -Wall -Wextra -Werror
TARGET_FLAGS = --target=x86_64-unknown-none-elf -ffreestanding -fno-stack-protector -mno-red-zone -mgeneral-regs-only -O2

all: $(OUT)/libsexos_nvk_discovery.a $(OUT)/libsexos_nvk_presentation.a

$(OUT):
	mkdir -p $@

$(OUT)/%.o: %.c identity.h | $(OUT)
	$(TARGET_CC) $(WARN) $(TARGET_FLAGS) -c $< -o $@

$(OUT)/libsexos_nvk_discovery.a: $(OUT)/identity.o $(OUT)/device_info_v2.o $(OUT)/device_admission.o $(OUT)/request.o $(OUT)/query.o $(OUT)/bound_memory.o $(OUT)/dispatcher.o $(OUT)/memory_object.o $(OUT)/memory_pool.o $(OUT)/runtime.o $(OUT)/listen.o $(OUT)/resource.o $(OUT)/resource_reply.o $(OUT)/submit.o $(OUT)/submit_reply.o
	$(TARGET_AR) rcs $@ $^

$(OUT)/presentation.o: presentation.c presentation.h | $(OUT)
	$(TARGET_CC) $(WARN) $(TARGET_FLAGS) -c $< -o $@

$(OUT)/libsexos_nvk_presentation.a: $(OUT)/presentation.o
	$(TARGET_AR) rcs $@ $^

$(OUT)/runtime.o $(OUT)/listen.o: runtime.h listen.h dispatcher.h memory_pool.h memory_object.h bound_memory.h resource.h submit.h
$(OUT)/dispatcher.o $(OUT)/memory_object.o $(OUT)/memory_pool.o: dispatcher.h memory_pool.h memory_object.h bound_memory.h resource.h submit.h
$(OUT)/device_admission.o: device_admission.h
$(OUT)/bound_memory.o: bound_memory.h resource.h
$(OUT)/resource.o $(OUT)/resource_reply.o: resource.h
$(OUT)/submit.o $(OUT)/submit_reply.o: submit.h

$(OUT)/test_identity: test_identity.c identity.c identity.h | $(OUT)
	$(HOST_CC) $(WARN) test_identity.c identity.c -o $@

$(OUT)/test_query: test_query.c query.c identity.c identity.h | $(OUT)
	$(HOST_CC) $(WARN) test_query.c query.c identity.c -o $@

$(OUT)/test_presentation: test_presentation.c presentation.c presentation.h | $(OUT)
	$(HOST_CC) $(WARN) test_presentation.c presentation.c -o $@

$(OUT)/test_resource: test_resource.c resource_reply.c resource.h | $(OUT)
	$(HOST_CC) $(WARN) test_resource.c resource_reply.c -o $@

$(OUT)/test_submit: test_submit.c submit_reply.c submit.h | $(OUT)
	$(HOST_CC) $(WARN) test_submit.c submit_reply.c -o $@

$(OUT)/test_bound_memory: test_bound_memory.c bound_memory.c resource_reply.c bound_memory.h resource.h | $(OUT)
	$(HOST_CC) $(WARN) test_bound_memory.c bound_memory.c resource_reply.c -o $@

DISPATCH_SOURCES = dispatcher.c memory_object.c memory_pool.c query.c identity.c bound_memory.c resource_reply.c submit_reply.c
$(OUT)/test_dispatcher: test_dispatcher.c mesa-port/sexos-enumerate.c mesa-port/sexos-enumerate.h runtime.c runtime.h listen.h $(DISPATCH_SOURCES) dispatcher.h memory_pool.h memory_object.h identity.h bound_memory.h resource.h submit.h | $(OUT)
	$(HOST_CC) $(WARN) -I. test_dispatcher.c mesa-port/sexos-enumerate.c runtime.c $(DISPATCH_SOURCES) -o $@

$(OUT)/test_device_admission: test_device_admission.c device_admission.c device_admission.h identity.c identity.h | $(OUT)
	$(HOST_CC) $(WARN) test_device_admission.c device_admission.c identity.c -o $@

$(OUT)/device_info_v2.o: device_info_v2.h
$(OUT)/test_device_info_v2: test_device_info_v2.c device_info_v2.c device_info_v2.h identity.h | $(OUT)
	$(HOST_CC) $(WARN) test_device_info_v2.c device_info_v2.c -o $@

check: all $(OUT)/test_device_info_v2 $(OUT)/test_device_admission $(OUT)/test_dispatcher $(OUT)/test_bound_memory $(OUT)/test_submit $(OUT)/test_identity $(OUT)/test_query $(OUT)/test_presentation $(OUT)/test_resource
	$(OUT)/test_device_info_v2
	$(OUT)/test_device_admission
	$(OUT)/test_dispatcher
	$(OUT)/test_bound_memory
	$(OUT)/test_resource
	$(OUT)/test_submit
	$(OUT)/test_identity
	$(OUT)/test_query
	$(OUT)/test_presentation

.PHONY: all check
