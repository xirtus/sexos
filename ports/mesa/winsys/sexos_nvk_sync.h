/* SPDX-License-Identifier: MIT */
/* Vulkan sync objects on SexOS NVK, kept entirely in the program.
 *
 * The GPU service keeps one counter per context: the last sealed point the
 * GPU has passed (sexos_nvk_ring.h). A sync object is therefore only a small
 * record of "value V is reached when context C passes point P", plus a value
 * the CPU can set. Fences, binary semaphores and timeline semaphores are all
 * this one thing; a binary one uses value 1.
 *
 * No Mesa types here. The caller holds its own lock around each sync object
 * (the nvkmd glue uses one mutex per object).
 */
#ifndef SEXOS_NVK_SYNC_H
#define SEXOS_NVK_SYNC_H 1

#include "sexos_nvk_ring.h"

/* A context's completion state, shared by the context and by every sync
 * object that waits on one of its points, so a sync object may outlive the
 * context. */
struct sexos_nvk_progress {
   uint32_t refs;
   uint64_t context;                        /* the service's context id */
   const struct sexos_nvk3_status *status;  /* NULL once the context is gone */
   uint64_t final;                          /* completed value when it went */
   uint32_t lost;                           /* loss reason when it went */
};

struct sexos_nvk_progress *sexos_nvk_progress_new(const struct sexos_nvk3_status *status);
struct sexos_nvk_progress *sexos_nvk_progress_ref(struct sexos_nvk_progress *p);
void sexos_nvk_progress_unref(struct sexos_nvk_progress *p);
/* The context is going away: remember where it stood. The caller has waited
 * for the context to be idle, or it is lost. */
void sexos_nvk_progress_close(struct sexos_nvk_progress *p);
uint64_t sexos_nvk_progress_completed(const struct sexos_nvk_progress *p);
uint32_t sexos_nvk_progress_lost(const struct sexos_nvk_progress *p);

struct sexos_nvk_pending {
   uint64_t value;                    /* the sync value this stands for */
   struct sexos_nvk_progress *progress;
   uint64_t point;
};

struct sexos_nvk_sync {
   uint64_t value;                    /* reached so far */
   struct sexos_nvk_pending *pending; /* sorted by value, ascending */
   uint32_t count, room;
   bool lost;                         /* a context it waited on was lost */
};

enum sexos_nvk_sync_state {
   SEXOS_NVK_SYNC_REACHED,      /* the value is reached */
   SEXOS_NVK_SYNC_PENDING,      /* submitted to a GPU context, not yet passed */
   SEXOS_NVK_SYNC_UNSUBMITTED,  /* nothing submitted will reach it yet */
   SEXOS_NVK_SYNC_LOST,
};

void sexos_nvk_sync_init(struct sexos_nvk_sync *s, uint64_t initial);
void sexos_nvk_sync_finish(struct sexos_nvk_sync *s);
/* CPU signal: the value becomes at least `value` (1 for a binary object). */
void sexos_nvk_sync_signal(struct sexos_nvk_sync *s, uint64_t value);
/* Binary objects only: back to unsignalled, forgetting pending GPU work. */
void sexos_nvk_sync_reset(struct sexos_nvk_sync *s);
/* `value` will be reached when `progress` passes `point`. false = no memory. */
bool sexos_nvk_sync_attach(struct sexos_nvk_sync *s, uint64_t value,
                           struct sexos_nvk_progress *progress, uint64_t point);
/* Folds in what the GPU has passed and gives the current value. */
uint64_t sexos_nvk_sync_value(struct sexos_nvk_sync *s);
/* Where `value` stands. For PENDING, `*progress` and `*point` name the
 * context point to wait for (borrowed, valid while the caller's lock is held). */
enum sexos_nvk_sync_state sexos_nvk_sync_query(struct sexos_nvk_sync *s, uint64_t value,
                                               struct sexos_nvk_progress **progress,
                                               uint64_t *point);
/* Moves everything from `from` into `to` (Vulkan's temporary import and the
 * runtime's sync move). `from` ends reset. */
void sexos_nvk_sync_move(struct sexos_nvk_sync *to, struct sexos_nvk_sync *from);

#endif
