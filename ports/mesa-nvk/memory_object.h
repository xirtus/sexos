// SPDX-License-Identifier: MIT
#ifndef SEXOS_NVK_MEMORY_OBJECT_H
#define SEXOS_NVK_MEMORY_OBJECT_H
#include <stdint.h>

struct sexos_nvk_dispatcher;

/* Embedded once per owner device. Keep its address stable until all refs and
 * teardown replies have drained. Operations run on the dispatcher owner. */
struct sexos_nvk_memory_object {
    uint64_t epoch, handle;
    uint32_t refs;
};

struct sexos_nvk_private_binding {
    uint64_t va, size;
    uint32_t bind_alignment;
};

/* Publish a BOUND allocation once with an initial reference. */
struct sexos_nvk_memory_object *sexos_nvk_memory_publish(
    struct sexos_nvk_dispatcher *d, uint32_t task);
int sexos_nvk_object_ref(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_memory_object *obj);
int sexos_nvk_object_private_binding(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_memory_object *obj, struct sexos_nvk_private_binding *out);
/* The last reference starts asynchronous retirement. A lost device accepts
 * drops of existing references and retains its quarantined service backing. */
int sexos_nvk_object_unref(struct sexos_nvk_dispatcher *d, uint32_t task,
    struct sexos_nvk_memory_object *obj);
#endif
