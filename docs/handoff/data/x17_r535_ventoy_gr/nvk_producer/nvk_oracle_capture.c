/* SPDX-License-Identifier: MIT */
#define _POSIX_C_SOURCE 200809L

#include "nvk_oracle_capture.h"

#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define TRACE_LIMIT (64u * 1024 * 1024)
#define TRACE_RECORD_LIMIT 65536u
#define TRACE_FIELDS 8u
#define TRACE_RECORD_BYTES ((3u + TRACE_FIELDS) * sizeof(uint64_t))

static pthread_once_t init_once = PTHREAD_ONCE_INIT;
static pthread_mutex_t trace_lock = PTHREAD_MUTEX_INITIALIZER;
static int trace_fd = -1;
static size_t trace_bytes;
static uint64_t record_count;

static _Noreturn void
capture_failed(const char *cause)
{
   if (trace_fd >= 0)
      close(trace_fd);
   fprintf(stderr, "NVK oracle capture incomplete: %s\n", cause);
   _Exit(125);
}

static void
write_all(const void *ptr, size_t size)
{
   const unsigned char *data = ptr;
   while (size) {
      ssize_t count = write(trace_fd, data, size);
      if (count < 0 && errno == EINTR)
         continue;
      if (count <= 0)
         capture_failed("write failed");
      data += count;
      size -= count;
   }
}

static uint64_t
record_locked(enum nvk_oracle_kind kind, const void *data, size_t size,
              const uint64_t fields[TRACE_FIELDS])
{
   uint64_t header[3 + TRACE_FIELDS] = { kind, ++record_count, size };
   if (fields)
      memcpy(header + 3, fields, TRACE_FIELDS * sizeof(uint64_t));
   write_all(header, sizeof(header));
   write_all(data, size);
   trace_bytes += sizeof(header) + size;
   return record_count;
}

static void
trace_finish(void)
{
   pthread_mutex_lock(&trace_lock);
   const uint64_t fields[TRACE_FIELDS] = { record_count, trace_bytes };
   record_locked(NVK_ORACLE_END, NULL, 0, fields);
   if (fsync(trace_fd) < 0 || close(trace_fd) < 0)
      capture_failed("finish failed");
   trace_fd = -1;
   pthread_mutex_unlock(&trace_lock);
}

static void
trace_init(void)
{
   const char *path = getenv("NVK_ORACLE_CAPTURE");
   if (!path || !*path)
      return;
   if (*path != '/')
      capture_failed("capture path must be absolute");

   const uint32_t endian = 1;
   if (*(const unsigned char *)&endian != 1)
      capture_failed("capture requires little-endian producers");

   trace_fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
   if (trace_fd < 0)
      capture_failed("cannot create new capture");
   if (atexit(trace_finish))
      capture_failed("cannot register capture footer");
   static const char magic[8] = { 'N', 'V', 'K', 'O', 'R', 'A', '1', '\0' };
   write_all(magic, sizeof(magic));
   trace_bytes = sizeof(magic);
}

uint64_t
nvk_oracle_record(enum nvk_oracle_kind kind, const void *data, size_t size,
                  const uint64_t fields[TRACE_FIELDS])
{
   const int saved_errno = errno;
   pthread_once(&init_once, trace_init);
   pthread_mutex_lock(&trace_lock);
   uint64_t id = 0;
   if (trace_fd >= 0) {
      if ((!data && size) || record_count >= TRACE_RECORD_LIMIT - 1 ||
          TRACE_LIMIT - trace_bytes < 2 * TRACE_RECORD_BYTES ||
          size > TRACE_LIMIT - trace_bytes - 2 * TRACE_RECORD_BYTES)
         capture_failed("record or byte budget exceeded");
      id = record_locked(kind, data, size, fields);
   }
   pthread_mutex_unlock(&trace_lock);
   errno = saved_errno;
   return id;
}
