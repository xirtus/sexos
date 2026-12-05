/* SPDX-License-Identifier: MIT */
/* Host test: program-side sync objects over per-context completion counters. */
#include "sexos_nvk_sync.h"
#include <assert.h>
#include <stdio.h>

int main(void)
{
   struct sexos_nvk3_status a = { .context = 11 }, b = { .context = 12 };
   struct sexos_nvk_progress *pa = sexos_nvk_progress_new(&a), *pb = sexos_nvk_progress_new(&b);
   struct sexos_nvk_progress *got = NULL;
   uint64_t point = 0;

   /* A fence: unsubmitted, then pending on context A point 3, then reached. */
   struct sexos_nvk_sync f;
   sexos_nvk_sync_init(&f, 0);
   assert(sexos_nvk_sync_query(&f, 1, &got, &point) == SEXOS_NVK_SYNC_UNSUBMITTED);
   assert(sexos_nvk_sync_attach(&f, 1, pa, 3));
   assert(sexos_nvk_sync_query(&f, 1, &got, &point) == SEXOS_NVK_SYNC_PENDING && got == pa && point == 3);
   a.completed = 2;
   assert(sexos_nvk_sync_value(&f) == 0);
   a.completed = 3;
   assert(sexos_nvk_sync_query(&f, 1, &got, &point) == SEXOS_NVK_SYNC_REACHED && f.count == 0);
   sexos_nvk_sync_reset(&f);
   assert(sexos_nvk_sync_value(&f) == 0);

   /* A timeline fed by two contexts and the CPU, attached out of order. */
   struct sexos_nvk_sync t;
   sexos_nvk_sync_init(&t, 0);
   assert(sexos_nvk_sync_attach(&t, 30, pb, 2) && sexos_nvk_sync_attach(&t, 10, pa, 4) &&
          sexos_nvk_sync_attach(&t, 20, pa, 5));
   assert(t.pending[0].value == 10 && t.pending[2].value == 30);
   assert(sexos_nvk_sync_query(&t, 15, &got, &point) == SEXOS_NVK_SYNC_PENDING && got == pa && point == 5);
   assert(sexos_nvk_sync_query(&t, 31, &got, &point) == SEXOS_NVK_SYNC_UNSUBMITTED);
   b.completed = 2; /* the later value lands first: a timeline only rises */
   assert(sexos_nvk_sync_value(&t) == 30 && t.count == 0);
   assert(sexos_nvk_sync_attach(&t, 25, pa, 9) && t.count == 0); /* already passed */
   sexos_nvk_sync_signal(&t, 40);
   assert(sexos_nvk_sync_value(&t) == 40);

   /* A lost context is reported, not waited on forever. */
   assert(sexos_nvk_sync_attach(&t, 50, pa, 7));
   a.lost = SEXOS_NVK3_LOST_FAULT;
   assert(sexos_nvk_sync_query(&t, 50, &got, &point) == SEXOS_NVK_SYNC_LOST);
   assert(sexos_nvk_sync_query(&t, 40, &got, &point) == SEXOS_NVK_SYNC_REACHED);
   a.lost = 0;

   /* The context goes away while a sync object still names it. */
   assert(sexos_nvk_sync_attach(&f, 1, pb, 6));
   b.completed = 6;
   sexos_nvk_progress_close(pb);
   sexos_nvk_progress_unref(pb);
   b.completed = 0; /* the page is no longer ours to read */
   assert(sexos_nvk_sync_query(&f, 1, &got, &point) == SEXOS_NVK_SYNC_REACHED);

   /* Move carries value and pending work; the source ends empty. */
   struct sexos_nvk_sync m;
   sexos_nvk_sync_init(&m, 0);
   assert(sexos_nvk_sync_attach(&m, 1, pa, 8));
   sexos_nvk_sync_move(&f, &m);
   assert(m.count == 0 && m.value == 0);
   assert(sexos_nvk_sync_query(&f, 1, &got, &point) == SEXOS_NVK_SYNC_PENDING && point == 8);

   sexos_nvk_sync_finish(&f);
   sexos_nvk_sync_finish(&t);
   sexos_nvk_sync_finish(&m);
   assert(pa->refs == 1);
   sexos_nvk_progress_unref(pa);
   puts("sync ok");
   return 0;
}
