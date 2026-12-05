/* SPDX-License-Identifier: MIT */
/* NVK service contract v3: the per-context command ring and status page.
 *
 * Shape agreed with the GPU service owner on 2026-12-05
 * (ports/mesa/NVK_SERVICE_DESIGN.md). Proposal until the Rust definition
 * lands in crates/sex-pdx; the two must then be kept equal by a test.
 *
 * Two 4 KiB pages per context, both owned by the service and lent to the
 * program: the RING page is written only by the program, the STATUS page only
 * by the service (the program's alias of it is read-only).
 *
 * All fields are little-endian. The service copies a record once before it
 * validates it and never reads it again.
 */
#ifndef SEXOS_NVK_RING_H
#define SEXOS_NVK_RING_H 1

#include <stdbool.h>
#include <stdint.h>
#include <string.h>

#define SEXOS_NVK3_MAGIC   UINT32_C(0x334b564e) /* "NVK3" */
#define SEXOS_NVK3_VERSION UINT32_C(3)
#define SEXOS_NVK3_PAGE    4096u
#define SEXOS_NVK3_RECORDS 63u

enum sexos_nvk3_op {
   /* One GPFIFO entry. w0 = GPU address, w1 = bytes (multiple of 4, below
    * 1 << 23). flags bit 0 = no prefetch. */
   SEXOS_NVK3_EXEC   = 1,
   /* Map part of a pinned object. flags = PTE kind. w0 = GPU address,
    * w1 = object handle, w2 = byte offset in the object, w3 = bytes. */
   SEXOS_NVK3_BIND   = 2,
   /* Remove mappings. w0 = GPU address, w3 = bytes. */
   SEXOS_NVK3_UNBIND = 3,
   /* Turn sparse behaviour (unbacked reads give zero, no fault) on or off
    * for a range. flags bit 0 = on. w0 = GPU address, w3 = bytes. */
   SEXOS_NVK3_SPARSE = 4,
   /* Records after this one, up to the next SEAL, run only after context
    * w0 has completed its point w1. The context must belong to the same
    * program and the point must already be sealed there: anything else is
    * refused and loses this context. */
   SEXOS_NVK3_WAIT   = 5,
   /* Ends a batch. w0 = this context's next point (last point + 1). The
    * service appends its own semaphore release and raises `completed` to w0
    * once the GPU has passed it. */
   SEXOS_NVK3_SEAL   = 6,
};

#define SEXOS_NVK3_EXEC_NO_PREFETCH UINT32_C(1)
#define SEXOS_NVK3_SPARSE_ON        UINT32_C(1)

struct sexos_nvk3_record {
   uint32_t op;
   uint32_t flags;
   uint64_t w[7];
};

/* Program-written page. */
struct sexos_nvk3_ring {
   uint32_t tail;        /* records ever written, modulo 2^32 */
   uint32_t reserved[15];
   struct sexos_nvk3_record records[SEXOS_NVK3_RECORDS];
};

/* Service-written page. */
struct sexos_nvk3_status {
   uint32_t magic;
   uint32_t version;
   uint64_t epoch;       /* GPU service epoch this context lives in */
   uint64_t context;     /* context id, the w0 of another context's WAIT */
   uint32_t head;        /* records ever consumed, modulo 2^32 */
   uint32_t awake;       /* nonzero: the service will look at the ring unasked */
   uint64_t completed;   /* last point the GPU has passed */
   uint32_t lost;        /* nonzero: context is dead (enum sexos_nvk3_lost) */
   uint32_t reserved;
   /* GPU address of this context's release word: a service page mapped
    * read-only in the program's GPU address space, below the usable range.
    * The service's own semaphore release writes the point here; another
    * context's WAIT becomes a GPU semaphore acquire on it. */
   uint64_t release_va;
};

enum sexos_nvk3_lost {
   SEXOS_NVK3_LOST_EPOCH   = 1, /* GPU or service restarted */
   SEXOS_NVK3_LOST_FAULT   = 2, /* the context faulted on the GPU */
   SEXOS_NVK3_LOST_RECORD  = 3, /* a record was refused */
   SEXOS_NVK3_LOST_TIMEOUT = 4, /* the GPU stopped answering */
};

_Static_assert(sizeof(struct sexos_nvk3_record) == 64, "record is one cache line");
_Static_assert(sizeof(struct sexos_nvk3_ring) == SEXOS_NVK3_PAGE, "ring is one page");
_Static_assert(sizeof(struct sexos_nvk3_status) <= SEXOS_NVK3_PAGE, "status fits a page");

/* What the back end needs from the platform; the host tests supply a model. */
struct sexos_nvk3_port {
   /* Tell the service the ring has work. Only called when `awake` reads 0. */
   void (*kick)(void *user);
   /* Give up the processor briefly while the ring is full. */
   void (*yield)(void *user);
   void *user;
};

struct sexos_nvk3_writer {
   struct sexos_nvk3_ring *ring;
   const struct sexos_nvk3_status *status;
   struct sexos_nvk3_port port;
   uint32_t tail;        /* private copy: the ring page is never read back */
   uint64_t point;       /* last sealed point */
};

static inline uint32_t
sexos_nvk3_load32(const uint32_t *p)
{
   return __atomic_load_n(p, __ATOMIC_ACQUIRE);
}

static inline uint64_t
sexos_nvk3_load64(const uint64_t *p)
{
   return __atomic_load_n(p, __ATOMIC_ACQUIRE);
}

/* Checks the lent pages before first use. */
static inline bool
sexos_nvk3_writer_init(struct sexos_nvk3_writer *w, struct sexos_nvk3_ring *ring,
                       const struct sexos_nvk3_status *status,
                       const struct sexos_nvk3_port *port)
{
   if (status->magic != SEXOS_NVK3_MAGIC || status->version != SEXOS_NVK3_VERSION ||
       status->epoch == 0 || sexos_nvk3_load32(&status->head) != 0 ||
       sexos_nvk3_load64(&status->completed) != 0)
      return false;
   *w = (struct sexos_nvk3_writer){ .ring = ring, .status = status, .port = *port };
   __atomic_store_n(&ring->tail, 0, __ATOMIC_RELEASE);
   return true;
}

static inline uint32_t
sexos_nvk3_lost(const struct sexos_nvk3_writer *w)
{
   return sexos_nvk3_load32(&w->status->lost);
}

/* The agreed order: record, then the released tail, then read `awake`. The
 * service clears `awake` and then looks at the tail once more before it sleeps,
 * so one of the two always sees the other. */
static inline void
sexos_nvk3_publish(struct sexos_nvk3_writer *w)
{
   __atomic_store_n(&w->ring->tail, w->tail, __ATOMIC_SEQ_CST);
   if (__atomic_load_n(&w->status->awake, __ATOMIC_SEQ_CST) == 0)
      w->port.kick(w->port.user);
}

/* Appends one record. Returns false once the context is lost. A full ring
 * publishes what is queued and waits for the service to consume. */
static inline bool
sexos_nvk3_put(struct sexos_nvk3_writer *w, const struct sexos_nvk3_record *r)
{
   for (;;) {
      if (sexos_nvk3_lost(w))
         return false;
      uint32_t used = w->tail - sexos_nvk3_load32(&w->status->head);
      if (used > SEXOS_NVK3_RECORDS)
         return false; /* a head beyond our tail: the status page is not sane */
      if (used < SEXOS_NVK3_RECORDS)
         break;
      sexos_nvk3_publish(w);
      w->port.yield(w->port.user);
   }
   memcpy(&w->ring->records[w->tail % SEXOS_NVK3_RECORDS], r, sizeof(*r));
   w->tail++;
   return true;
}

/* Ends the batch and hands it to the service. Returns the batch's point, or
 * 0 if the context is lost. */
static inline uint64_t
sexos_nvk3_seal(struct sexos_nvk3_writer *w)
{
   const struct sexos_nvk3_record r = { .op = SEXOS_NVK3_SEAL, .w = { w->point + 1 } };
   if (!sexos_nvk3_put(w, &r))
      return 0;
   w->point++;
   sexos_nvk3_publish(w);
   return w->point;
}

static inline bool
sexos_nvk3_passed(const struct sexos_nvk3_writer *w, uint64_t point)
{
   return sexos_nvk3_load64(&w->status->completed) >= point;
}

#endif
