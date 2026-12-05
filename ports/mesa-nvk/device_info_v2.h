// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_DEVICE_INFO_V2_H
#define SEXOS_NVK_DEVICE_INFO_V2_H
#include <stdbool.h>
#include <stdint.h>

#define SEXOS_NVK_INFO_OPCODE UINT64_C(0x4e564402)
#define SEXOS_NVK_INFO_VERSION UINT64_C(2)
#define SEXOS_NVK_INFO_VALUE_MASK UINT64_C(0xffffffffffff)
#define SEXOS_NVK_INFO_TAG UINT64_C(0xd200)
#define SEXOS_NVK_INFO_PAGE_BYTES UINT64_C(4096)
#define SEXOS_NVK_INFO_SYNC_TIMELINE UINT64_C(1)
#define SEXOS_NVK_INFO_SYNC_BINARY UINT64_C(2)

enum sexos_nvk_info_field {
    SEXOS_NVK_INFO_EPOCH = 0, SEXOS_NVK_INFO_IDS = 1, SEXOS_NVK_INFO_PCI = 2,
    SEXOS_NVK_INFO_ENGINES = 3, SEXOS_NVK_INFO_CLASSES_A = 4, SEXOS_NVK_INFO_CLASSES_B = 5,
    SEXOS_NVK_INFO_TOPOLOGY = 6, SEXOS_NVK_INFO_VRAM = 7, SEXOS_NVK_INFO_GART = 8,
    SEXOS_NVK_INFO_BAR = 9, SEXOS_NVK_INFO_VA = 10, SEXOS_NVK_INFO_BIND_ALIGNMENT = 11,
    SEXOS_NVK_INFO_SYNC = 12, SEXOS_NVK_INFO_FIELD_COUNT = 13
};
enum sexos_nvk_info_pci_type {
    SEXOS_NVK_INFO_DISCRETE = 1, SEXOS_NVK_INFO_INTEGRATED = 2
};

/* Host-native structure only. Never transmit its padding or memory image. */
struct sexos_nvk_device_info_v2 {
    uint64_t epoch, engines, sync;
    uint16_t vendor, device, chipset, segment;
    uint8_t bus, slot, function, revision, pci_type;
    uint16_t cls_copy, cls_2d, cls_3d, cls_m2mf, cls_compute;
    uint8_t sm, gpc_count, sm_per_tpc, max_warps_per_sm;
    uint16_t tpc_count;
    uint64_t vram_bytes, gart_bytes, bar_bytes, va_bytes;
    uint32_t bind_alignment;
};
struct sexos_nvk_info_request {
    uint64_t opcode, version, selector, expected_epoch;
};
enum sexos_nvk_info_status {
    SEXOS_NVK_INFO_MORE, SEXOS_NVK_INFO_UNRELATED, SEXOS_NVK_INFO_COMPLETE,
    SEXOS_NVK_INFO_UNAVAILABLE, SEXOS_NVK_INFO_INVALID
};
/* Zero initialize. A domain's single dispatcher retains this state and its
 * pending route across timeouts. This codec never polls or enqueues. */
struct sexos_nvk_info_reader {
    uint64_t values[SEXOS_NVK_INFO_FIELD_COUNT];
    unsigned step;
    enum sexos_nvk_info_status status;
};
bool sexos_nvk_info_request_valid(const struct sexos_nvk_info_request *request);
bool sexos_nvk_info_next(const struct sexos_nvk_info_reader *reader,
                         struct sexos_nvk_info_request *out);
enum sexos_nvk_info_status sexos_nvk_info_receive(
    struct sexos_nvk_info_reader *reader, uint64_t message_type,
    uint32_t sender_pd, uint64_t word);
bool sexos_nvk_info_snapshot(const struct sexos_nvk_info_reader *reader,
                             struct sexos_nvk_device_info_v2 *out);
#endif
