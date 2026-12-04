// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_RESOURCE_H
#define SEXOS_NVK_RESOURCE_H
#include <stdint.h>

/* One outstanding PD53 call per domain. Dispatch the asynchronous reply
 * (type 1, sender 53) before issuing another call. Free from the same task.
 * Allocate 4096 through 32768 bytes in 4096-byte increments, with alignment 4096. */
uint64_t sexos_nvk_alloc_vram(uint64_t slot, uint64_t bytes, uint64_t align);
uint64_t sexos_nvk_alloc_sysmem(uint64_t slot, uint64_t bytes, uint64_t align);
uint64_t sexos_nvk_free_memory(uint64_t slot, uint64_t handle);
uint64_t sexos_nvk_free_vram(uint64_t slot, uint64_t handle);

uint64_t sexos_nvk_reserve_va(uint64_t slot, uint64_t bytes, uint64_t align);
uint64_t sexos_nvk_map_va(uint64_t slot, uint64_t va, uint64_t handle);
uint64_t sexos_nvk_unmap_va(uint64_t slot, uint64_t va);
uint64_t sexos_nvk_release_va(uint64_t slot, uint64_t va);

enum sexos_nvk_resource_result {
    SEXOS_NVK_RESOURCE_UNRELATED, SEXOS_NVK_RESOURCE_INVALID,
    SEXOS_NVK_RESOURCE_UNAVAILABLE, SEXOS_NVK_RESOURCE_BUSY,
    SEXOS_NVK_RESOURCE_LOST, SEXOS_NVK_RESOURCE_PROTOCOL_ERROR,
    SEXOS_NVK_RESOURCE_OK
};
/* Decodes a VRAM allocation reply, or a zero-word ACK with a null output. */
enum sexos_nvk_resource_result sexos_nvk_resource_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *alloc_handle);
enum sexos_nvk_resource_result sexos_nvk_sysmem_alloc_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *alloc_handle);
enum sexos_nvk_resource_result sexos_nvk_reserve_reply(
    uint64_t type, uint32_t sender, uint64_t value, uint64_t *va);
#endif
