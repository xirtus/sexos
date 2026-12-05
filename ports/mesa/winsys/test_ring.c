/* SPDX-License-Identifier: MIT */
/* Host test: the ring writer against a model of the service's consumer. */
#include "sexos_nvk_ring.h"
#include <assert.h>
#include <stdio.h>

static struct sexos_nvk3_ring ring;
static struct sexos_nvk3_status status;
static unsigned kicks, yields, execs, binds;
static uint64_t waits_seen;

/* The service side: snapshot each record once, check SEAL points, complete. */
static void serve(void)
{
   uint32_t tail = __atomic_load_n(&ring.tail, __ATOMIC_SEQ_CST);
   while (status.head != tail) {
      struct sexos_nvk3_record r;
      memcpy(&r, &ring.records[status.head % SEXOS_NVK3_RECORDS], sizeof(r));
      switch (r.op) {
      case SEXOS_NVK3_EXEC: assert(r.w[1] % 4 == 0 && r.w[1] < (1u << 23)); execs++; break;
      case SEXOS_NVK3_BIND: binds++; break;
      case SEXOS_NVK3_WAIT: waits_seen += r.w[1]; break;
      case SEXOS_NVK3_SEAL:
         if (r.w[0] != status.completed + 1) { status.lost = SEXOS_NVK3_LOST_RECORD; return; }
         status.completed = r.w[0];
         break;
      default: status.lost = SEXOS_NVK3_LOST_RECORD; return;
      }
      status.head++;
   }
}
static void kick(void *u) { (void)u; kicks++; if (!u) serve(); }
static void yield(void *u) { (void)u; yields++; serve(); }

int main(void)
{
   struct sexos_nvk3_writer w;
   struct sexos_nvk3_port port = { kick, yield, NULL };

   /* A page that is not a v3 status page is refused. */
   assert(!sexos_nvk3_writer_init(&w, &ring, &status, &port));
   status = (struct sexos_nvk3_status){ .magic = SEXOS_NVK3_MAGIC,
      .version = SEXOS_NVK3_VERSION, .epoch = 7, .context = 1 };
   assert(sexos_nvk3_writer_init(&w, &ring, &status, &port));

   /* One batch: wait, bind, two pushes, seal. Asleep service gets one kick. */
   struct sexos_nvk3_record r = { .op = SEXOS_NVK3_WAIT, .w = { 2, 5 } };
   assert(sexos_nvk3_put(&w, &r));
   r = (struct sexos_nvk3_record){ .op = SEXOS_NVK3_BIND, .w = { 0x120000000, 9, 0, 4096 } };
   assert(sexos_nvk3_put(&w, &r));
   r = (struct sexos_nvk3_record){ .op = SEXOS_NVK3_EXEC, .w = { 0x120000000, 64 } };
   assert(sexos_nvk3_put(&w, &r) && sexos_nvk3_put(&w, &r));
   assert(kicks == 0 && !sexos_nvk3_passed(&w, 1));
   assert(sexos_nvk3_seal(&w) == 1);
   assert(kicks == 1 && execs == 2 && binds == 1 && waits_seen == 5);
   assert(sexos_nvk3_passed(&w, 1) && !sexos_nvk3_passed(&w, 2));

   /* An awake service is not kicked. */
   status.awake = 1;
   assert(sexos_nvk3_put(&w, &r) && sexos_nvk3_seal(&w) == 2 && kicks == 1);
   assert(!sexos_nvk3_passed(&w, 2));
   serve();
   assert(sexos_nvk3_passed(&w, 2));

   /* A full ring publishes and waits instead of overwriting: many times the
    * ring's size goes through in order, wrapping the record index. */
   status.awake = 0;
   w.port.user = &w; /* kicks no longer serve: only yield makes room */
   unsigned before = execs;
   for (unsigned i = 0; i < 1000; i++)
      assert(sexos_nvk3_put(&w, &r));
   assert(yields > 0);
   uint64_t p = sexos_nvk3_seal(&w);
   serve();
   assert(p == 3 && execs == before + 1000 && sexos_nvk3_passed(&w, 3));

   /* A wrong point loses the context, and the writer then refuses work. */
   w.point = 40;
   w.port.user = NULL;
   assert(sexos_nvk3_seal(&w) == 41);
   assert(sexos_nvk3_lost(&w) == SEXOS_NVK3_LOST_RECORD);
   assert(!sexos_nvk3_put(&w, &r) && sexos_nvk3_seal(&w) == 0);

   /* A status page whose head runs past the tail is refused, not followed. */
   status.lost = 0; status.head = w.tail + 5;
   assert(!sexos_nvk3_put(&w, &r));
   puts("ring ok");
   return 0;
}
