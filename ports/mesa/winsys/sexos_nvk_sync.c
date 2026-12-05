/* SPDX-License-Identifier: MIT */
#include "sexos_nvk_sync.h"
#include <stdlib.h>

struct sexos_nvk_progress *
sexos_nvk_progress_new(const struct sexos_nvk3_status *status)
{
   struct sexos_nvk_progress *p = calloc(1, sizeof(*p));
   if (p) {
      p->refs = 1;
      p->status = status;
      p->context = status->context;
   }
   return p;
}

struct sexos_nvk_progress *
sexos_nvk_progress_ref(struct sexos_nvk_progress *p)
{
   __atomic_add_fetch(&p->refs, 1, __ATOMIC_RELAXED);
   return p;
}

void
sexos_nvk_progress_unref(struct sexos_nvk_progress *p)
{
   if (p && __atomic_sub_fetch(&p->refs, 1, __ATOMIC_ACQ_REL) == 0)
      free(p);
}

void
sexos_nvk_progress_close(struct sexos_nvk_progress *p)
{
   const struct sexos_nvk3_status *status = p->status;
   if (!status)
      return;
   __atomic_store_n(&p->final, sexos_nvk3_load64(&status->completed), __ATOMIC_RELEASE);
   __atomic_store_n(&p->lost, sexos_nvk3_load32(&status->lost), __ATOMIC_RELEASE);
   __atomic_store_n(&p->status, NULL, __ATOMIC_RELEASE);
}

uint64_t
sexos_nvk_progress_completed(const struct sexos_nvk_progress *p)
{
   const struct sexos_nvk3_status *status = __atomic_load_n(&p->status, __ATOMIC_ACQUIRE);
   return status ? sexos_nvk3_load64(&status->completed)
                 : __atomic_load_n(&p->final, __ATOMIC_ACQUIRE);
}

uint32_t
sexos_nvk_progress_lost(const struct sexos_nvk_progress *p)
{
   const struct sexos_nvk3_status *status = __atomic_load_n(&p->status, __ATOMIC_ACQUIRE);
   return status ? sexos_nvk3_load32(&status->lost)
                 : __atomic_load_n(&p->lost, __ATOMIC_ACQUIRE);
}

void
sexos_nvk_sync_init(struct sexos_nvk_sync *s, uint64_t initial)
{
   *s = (struct sexos_nvk_sync){ .value = initial };
}

static void
drop_all(struct sexos_nvk_sync *s)
{
   for (uint32_t i = 0; i < s->count; i++)
      sexos_nvk_progress_unref(s->pending[i].progress);
   s->count = 0;
}

void
sexos_nvk_sync_finish(struct sexos_nvk_sync *s)
{
   drop_all(s);
   free(s->pending);
   *s = (struct sexos_nvk_sync){0};
}

/* Drops the entries the value has caught up with. */
static void
trim(struct sexos_nvk_sync *s)
{
   uint32_t keep = 0;
   for (uint32_t i = 0; i < s->count; i++) {
      if (s->pending[i].value <= s->value)
         sexos_nvk_progress_unref(s->pending[i].progress);
      else
         s->pending[keep++] = s->pending[i];
   }
   s->count = keep;
}

void
sexos_nvk_sync_signal(struct sexos_nvk_sync *s, uint64_t value)
{
   if (value > s->value)
      s->value = value;
   trim(s);
}

void
sexos_nvk_sync_reset(struct sexos_nvk_sync *s)
{
   drop_all(s);
   s->value = 0;
   s->lost = false;
}

bool
sexos_nvk_sync_attach(struct sexos_nvk_sync *s, uint64_t value,
                      struct sexos_nvk_progress *progress, uint64_t point)
{
   if (value <= s->value)
      return true; /* already reached: nothing to remember */
   if (s->count == s->room) {
      uint32_t room = s->room ? s->room * 2 : 4;
      void *grown = realloc(s->pending, room * sizeof(*s->pending));
      if (!grown)
         return false;
      s->pending = grown;
      s->room = room;
   }
   uint32_t at = s->count;
   while (at > 0 && s->pending[at - 1].value > value) {
      s->pending[at] = s->pending[at - 1];
      at--;
   }
   s->pending[at] = (struct sexos_nvk_pending){ value, sexos_nvk_progress_ref(progress), point };
   s->count++;
   return true;
}

uint64_t
sexos_nvk_sync_value(struct sexos_nvk_sync *s)
{
   for (uint32_t i = 0; i < s->count; i++) {
      const struct sexos_nvk_pending *p = &s->pending[i];
      if (sexos_nvk_progress_completed(p->progress) >= p->point) {
         if (p->value > s->value)
            s->value = p->value;
      } else if (sexos_nvk_progress_lost(p->progress)) {
         s->lost = true;
      }
   }
   trim(s);
   return s->value;
}

enum sexos_nvk_sync_state
sexos_nvk_sync_query(struct sexos_nvk_sync *s, uint64_t value,
                     struct sexos_nvk_progress **progress, uint64_t *point)
{
   if (sexos_nvk_sync_value(s) >= value)
      return SEXOS_NVK_SYNC_REACHED;
   /* The first submitted point that reaches the value. A lost context never
    * will, and nothing behind it can be trusted to. */
   for (uint32_t i = 0; i < s->count; i++) {
      if (s->pending[i].value < value)
         continue;
      if (sexos_nvk_progress_lost(s->pending[i].progress))
         return SEXOS_NVK_SYNC_LOST;
      *progress = s->pending[i].progress;
      *point = s->pending[i].point;
      return SEXOS_NVK_SYNC_PENDING;
   }
   return s->lost ? SEXOS_NVK_SYNC_LOST : SEXOS_NVK_SYNC_UNSUBMITTED;
}

void
sexos_nvk_sync_move(struct sexos_nvk_sync *to, struct sexos_nvk_sync *from)
{
   sexos_nvk_sync_finish(to);
   *to = *from;
   *from = (struct sexos_nvk_sync){0};
}
