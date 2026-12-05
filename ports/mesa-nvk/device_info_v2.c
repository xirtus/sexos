// SPDX-License-Identifier: MIT
#include "device_info_v2.h"
#include "identity.h"

bool sexos_nvk_info_request_valid(const struct sexos_nvk_info_request *q)
{
    return q && q->opcode == SEXOS_NVK_INFO_OPCODE && q->version == SEXOS_NVK_INFO_VERSION &&
           q->selector < SEXOS_NVK_INFO_FIELD_COUNT && q->expected_epoch <= SEXOS_NVK_INFO_VALUE_MASK &&
           (q->selector == SEXOS_NVK_INFO_EPOCH || q->expected_epoch != 0);
}

bool sexos_nvk_info_next(const struct sexos_nvk_info_reader *r,
                         struct sexos_nvk_info_request *out)
{
    if (!r || !out || r->status != SEXOS_NVK_INFO_MORE || r->step > SEXOS_NVK_INFO_FIELD_COUNT)
        return false;
    *out = (struct sexos_nvk_info_request){
        .opcode = SEXOS_NVK_INFO_OPCODE, .version = SEXOS_NVK_INFO_VERSION,
        .selector = r->step == SEXOS_NVK_INFO_FIELD_COUNT ? SEXOS_NVK_INFO_EPOCH : r->step,
        .expected_epoch = r->values[SEXOS_NVK_INFO_EPOCH]
    };
    return sexos_nvk_info_request_valid(out);
}

static bool decode(const uint64_t *v, struct sexos_nvk_device_info_v2 *out)
{
    uint64_t ids = v[SEXOS_NVK_INFO_IDS], pci = v[SEXOS_NVK_INFO_PCI];
    uint64_t a = v[SEXOS_NVK_INFO_CLASSES_A], b = v[SEXOS_NVK_INFO_CLASSES_B];
    uint64_t topo = v[SEXOS_NVK_INFO_TOPOLOGY], align = v[SEXOS_NVK_INFO_BIND_ALIGNMENT];
    if ((ids >> 41) || (b >> 32) || (v[SEXOS_NVK_INFO_ENGINES] >> 6) ||
        (v[SEXOS_NVK_INFO_SYNC] >> 2) || align > UINT32_MAX ||
        align < SEXOS_NVK_INFO_PAGE_BYTES || (align & (align - 1)))
        return false;

    struct sexos_nvk_device_info_v2 d = {
        .epoch = v[SEXOS_NVK_INFO_EPOCH], .engines = v[SEXOS_NVK_INFO_ENGINES],
        .sync = v[SEXOS_NVK_INFO_SYNC], .vendor = (uint16_t)ids,
        .device = (uint16_t)(ids >> 16), .chipset = (uint16_t)(ids >> 32),
        .segment = (uint16_t)pci, .bus = (uint8_t)(pci >> 16),
        .slot = (pci >> 24) & 31, .function = (pci >> 29) & 7,
        .revision = (uint8_t)(pci >> 32), .pci_type = (uint8_t)(pci >> 40),
        .cls_copy = (uint16_t)a, .cls_2d = (uint16_t)(a >> 16), .cls_3d = (uint16_t)(a >> 32),
        .cls_m2mf = (uint16_t)b, .cls_compute = (uint16_t)(b >> 16),
        .sm = (uint8_t)topo, .gpc_count = (uint8_t)(topo >> 8),
        .tpc_count = (uint16_t)(topo >> 16), .sm_per_tpc = (uint8_t)(topo >> 32),
        .max_warps_per_sm = (uint8_t)(topo >> 40),
        .vram_bytes = v[SEXOS_NVK_INFO_VRAM] * SEXOS_NVK_INFO_PAGE_BYTES,
        .gart_bytes = v[SEXOS_NVK_INFO_GART] * SEXOS_NVK_INFO_PAGE_BYTES,
        .bar_bytes = v[SEXOS_NVK_INFO_BAR] * SEXOS_NVK_INFO_PAGE_BYTES,
        .va_bytes = v[SEXOS_NVK_INFO_VA] * SEXOS_NVK_INFO_PAGE_BYTES,
        .bind_alignment = (uint32_t)align
    };
    if (!d.epoch || d.vendor != 0x10de || !d.device || !d.chipset ||
        (d.pci_type != SEXOS_NVK_INFO_DISCRETE && d.pci_type != SEXOS_NVK_INFO_INTEGRATED) ||
        !d.sm || !d.gpc_count || d.tpc_count < d.gpc_count || !d.sm_per_tpc || !d.max_warps_per_sm ||
        (d.va_bytes && d.va_bytes < align))
        return false;
    /* BIND has no hardware class selector. All five other engine/class
     * pairs must agree, including an explicitly absent optional engine. */
    if (!!(d.engines & SEXOS_NVK_ENGINE_COPY) != !!d.cls_copy ||
        !!(d.engines & SEXOS_NVK_ENGINE_2D) != !!d.cls_2d ||
        !!(d.engines & SEXOS_NVK_ENGINE_GRAPHICS) != !!d.cls_3d ||
        !!(d.engines & SEXOS_NVK_ENGINE_M2MF) != !!d.cls_m2mf ||
        !!(d.engines & SEXOS_NVK_ENGINE_COMPUTE) != !!d.cls_compute)
        return false;
    *out = d;
    return true;
}

enum sexos_nvk_info_status sexos_nvk_info_receive(
    struct sexos_nvk_info_reader *r, uint64_t type, uint32_t sender, uint64_t word)
{
    if (!r)
        return SEXOS_NVK_INFO_INVALID;
    if (type != 1 || sender != 53)
        return SEXOS_NVK_INFO_UNRELATED;
    if (r->status != SEXOS_NVK_INFO_MORE)
        return r->status;
    struct sexos_nvk_info_request q;
    if (!sexos_nvk_info_next(r, &q))
        return r->status = SEXOS_NVK_INFO_INVALID;
    if (!word)
        return r->status = SEXOS_NVK_INFO_UNAVAILABLE;
    uint64_t value = word & SEXOS_NVK_INFO_VALUE_MASK;
    if ((word >> 48) != (SEXOS_NVK_INFO_TAG | q.selector) ||
        (q.selector == SEXOS_NVK_INFO_EPOCH && !value))
        return r->status = SEXOS_NVK_INFO_INVALID;
    if (r->step == SEXOS_NVK_INFO_FIELD_COUNT) {
        struct sexos_nvk_device_info_v2 decoded;
        r->status = value == q.expected_epoch && decode(r->values, &decoded)
            ? SEXOS_NVK_INFO_COMPLETE : SEXOS_NVK_INFO_INVALID;
    } else {
        r->values[q.selector] = value;
        r->step++;
    }
    return r->status;
}

bool sexos_nvk_info_snapshot(const struct sexos_nvk_info_reader *r,
                             struct sexos_nvk_device_info_v2 *out)
{
    if (!out)
        return false;
    *out = (struct sexos_nvk_device_info_v2){0};
    return r && r->status == SEXOS_NVK_INFO_COMPLETE && decode(r->values, out);
}
