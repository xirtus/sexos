// SPDX-License-Identifier: MIT
#include "device_info_v2.h"
#include <assert.h>
#include <string.h>

/* Synthetic values exercise every bit range. No hardware claims. */
static const uint64_t golden[] = {
    UINT64_C(0xd200000000000007), UINT64_C(0xd201017424dd10de),
    UINT64_C(0xd20201a6b1115678), UINT64_C(0xd203000000000037),
    UINT64_C(0xd204c797902dc6b5), UINT64_C(0xd2050000c7c00000),
    UINT64_C(0xd2063002001c0756), UINT64_C(0xd207000000200000),
    UINT64_C(0xd208000000010000), UINT64_C(0xd209000000008000),
    UINT64_C(0xd20a002000000000), UINT64_C(0xd20b000000010000),
    UINT64_C(0xd20c000000000003), UINT64_C(0xd200000000000007)
};
#define COUNT (sizeof(golden) / sizeof(golden[0]))

static enum sexos_nvk_info_status feed(struct sexos_nvk_info_reader *r, const uint64_t *words)
{
    for (unsigned i = 0; i < COUNT; ++i) {
        struct sexos_nvk_info_request q;
        assert(sexos_nvk_info_next(r, &q));
        assert(q.opcode == UINT64_C(0x4e564402) && q.version == 2);
        assert(q.selector == (i == COUNT - 1 ? 0 : i));
        assert(q.expected_epoch == (i == 0 ? 0 : 7));
        assert(sexos_nvk_info_receive(r, 1, 52, words[i]) == SEXOS_NVK_INFO_UNRELATED);
        assert(sexos_nvk_info_receive(r, 2, 53, words[i]) == SEXOS_NVK_INFO_UNRELATED);
        struct sexos_nvk_device_info_v2 partial = {.epoch = 1};
        assert(!sexos_nvk_info_snapshot(r, &partial) && !partial.epoch);
        enum sexos_nvk_info_status status = sexos_nvk_info_receive(r, 1, 53, words[i]);
        if (status != SEXOS_NVK_INFO_MORE)
            return status;
    }
    return r->status;
}

static void reject(unsigned field, uint64_t word, enum sexos_nvk_info_status expected)
{
    uint64_t words[COUNT];
    memcpy(words, golden, sizeof(words));
    words[field] = word;
    struct sexos_nvk_info_reader r = {0};
    assert(feed(&r, words) == expected);
    assert(sexos_nvk_info_receive(&r, 1, 53, golden[field]) == expected);
    struct sexos_nvk_info_request q;
    assert(!sexos_nvk_info_next(&r, &q));
    struct sexos_nvk_device_info_v2 d = {.epoch = 99};
    assert(!sexos_nvk_info_snapshot(&r, &d) && !d.epoch);
}

int main(void)
{
    struct sexos_nvk_info_reader r = {0};
    assert(feed(&r, golden) == SEXOS_NVK_INFO_COMPLETE);
    struct sexos_nvk_device_info_v2 d;
    assert(sexos_nvk_info_snapshot(&r, &d));
    assert(d.epoch == 7 && d.vendor == 0x10de && d.device == 0x24dd && d.chipset == 0x174);
    assert(d.segment == 0x5678 && d.bus == 0x11 && d.slot == 17 && d.function == 5);
    assert(d.revision == 0xa6 && d.pci_type == SEXOS_NVK_INFO_DISCRETE);
    assert(d.engines == 0x37 && d.cls_copy == 0xc6b5 && d.cls_2d == 0x902d);
    assert(d.cls_3d == 0xc797 && !d.cls_m2mf && d.cls_compute == 0xc7c0);
    assert(d.sm == 86 && d.gpc_count == 7 && d.tpc_count == 28);
    assert(d.sm_per_tpc == 2 && d.max_warps_per_sm == 48);
    assert(d.vram_bytes == UINT64_C(8) << 30 && d.gart_bytes == UINT64_C(256) << 20);
    assert(d.bar_bytes == UINT64_C(128) << 20 && d.va_bytes == UINT64_C(1) << 49);
    assert(d.bind_alignment == 65536 && d.sync == 3);
    uint64_t boundaries[COUNT];
    memcpy(boundaries, golden, sizeof(boundaries));
    boundaries[3] = UINT64_C(0xd203000000000000);
    boundaries[4] = UINT64_C(0xd204000000000000);
    boundaries[5] = UINT64_C(0xd205000000000000);
    boundaries[7] = UINT64_C(0xd207000000000000);
    boundaries[9] = UINT64_C(0xd209000000000000);
    boundaries[10] = UINT64_C(0xd20affffffffffff);
    boundaries[11] = UINT64_C(0xd20b000080000000);
    boundaries[12] = UINT64_C(0xd20c000000000000);
    r = (struct sexos_nvk_info_reader){0};
    assert(feed(&r, boundaries) == SEXOS_NVK_INFO_COMPLETE);
    assert(sexos_nvk_info_snapshot(&r, &d) && !d.sync && !d.engines && !d.bar_bytes);
    assert(d.va_bytes == UINT64_C(0x0ffffffffffff000) && d.bind_alignment == UINT32_C(0x80000000));
    for (unsigned i = 0; i < COUNT; ++i)
        reject(i, 0, SEXOS_NVK_INFO_UNAVAILABLE);
    reject(1, golden[2], SEXOS_NVK_INFO_INVALID);
    reject(1, golden[1] | (UINT64_C(1) << 41), SEXOS_NVK_INFO_INVALID);
    reject(2, golden[2] | (UINT64_C(1) << 41), SEXOS_NVK_INFO_INVALID);
    reject(3, golden[3] | 64, SEXOS_NVK_INFO_INVALID);
    reject(4, golden[4] & ~UINT64_C(0xffff), SEXOS_NVK_INFO_INVALID);
    reject(5, golden[5] | 1, SEXOS_NVK_INFO_INVALID);
    reject(5, golden[5] | (UINT64_C(1) << 32), SEXOS_NVK_INFO_INVALID);
    reject(6, golden[6] & ~UINT64_C(0xff00), SEXOS_NVK_INFO_INVALID);
    reject(11, golden[11] | 1, SEXOS_NVK_INFO_INVALID);
    reject(11, golden[11] | (UINT64_C(1) << 32), SEXOS_NVK_INFO_INVALID);
    reject(12, golden[12] | 4, SEXOS_NVK_INFO_INVALID);
    reject(13, golden[13] + 1, SEXOS_NVK_INFO_INVALID);
    reject(1, UINT64_C(0xd301017424dd10de), SEXOS_NVK_INFO_INVALID);
    reject(1, UINT64_C(0xd20d000000000001), SEXOS_NVK_INFO_INVALID);

    struct sexos_nvk_info_request q = {SEXOS_NVK_INFO_OPCODE, 2, 0, 0};
    assert(sexos_nvk_info_request_valid(&q));
    q.selector = 1;
    assert(!sexos_nvk_info_request_valid(&q));
    q.expected_epoch = 1;
    assert(sexos_nvk_info_request_valid(&q));
    q.selector = 13;
    assert(!sexos_nvk_info_request_valid(&q));
    q.selector = 0; q.expected_epoch = UINT64_C(1) << 48;
    assert(!sexos_nvk_info_request_valid(&q));
    q.expected_epoch = 0; q.version = 3;
    assert(!sexos_nvk_info_request_valid(&q));
    q.version = 2; q.opcode++;
    assert(!sexos_nvk_info_request_valid(&q));
    return 0;
}
