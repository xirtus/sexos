// Bounded, opt-in DRM_NOUVEAU_EXEC descriptor capture for Mesa 25.0.3 NVK.
// Build: cc -std=c11 -O2 -fPIC -shared -Wall -Wextra -o libexec_capture.so exec_capture.c -ldl -pthread
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#define NOUVEAU_EXEC_COMMAND 0x12UL
#define MAX_CALLS 128U
#define MAX_PUSHES 64U
#define MAX_BYTES (512U * 1024U)

// Linux v6.13 include/uapi/drm/nouveau_drm.h, structs drm_nouveau_exec{,_push}.
struct exec_request {
   uint32_t channel, push_count, wait_count, sig_count;
   uint64_t wait_ptr, sig_ptr, push_ptr;
};
struct exec_push {
   uint64_t va;
   uint32_t va_len, flags;
};
_Static_assert(sizeof(struct exec_request) == 40, "Nouveau EXEC ABI changed");
_Static_assert(sizeof(struct exec_push) == 16, "Nouveau EXEC push ABI changed");

typedef int (*drm_cmd_fn)(int, unsigned long, void *, unsigned long);
static drm_cmd_fn next_cmd;
static pthread_once_t once = PTHREAD_ONCE_INIT;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static int out_fd = -1;
static unsigned calls, lost_calls, lost_lines, bytes_written;

static void
open_trace(void)
{
   const char *path = getenv("X17_EXEC_TRACE");
   next_cmd = (drm_cmd_fn)dlsym(RTLD_NEXT, "drmCommandWriteRead");
   if (path && path[0] == '/')
      out_fd = open(path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
}

static void
line(const char *fmt, ...)
{
   if (out_fd < 0)
      return;
   char buf[256];
   va_list ap;
   va_start(ap, fmt);
   int n = vsnprintf(buf, sizeof(buf), fmt, ap);
   va_end(ap);
   if (n < 0 || (size_t)n >= sizeof(buf) || bytes_written + (unsigned)n > MAX_BYTES) {
      lost_lines++;
      return;
   }
   ssize_t wrote = write(out_fd, buf, (size_t)n);
   if (wrote == n)
      bytes_written += (unsigned)n;
   else
      lost_lines++;
}

int
drmCommandWriteRead(int fd, unsigned long command, void *data, unsigned long size)
{
   pthread_once(&once, open_trace);
   if (!next_cmd)
      return -ENOSYS;

   if (command != NOUVEAU_EXEC_COMMAND || size != sizeof(struct exec_request) || !data)
      return next_cmd(fd, command, data, size);

   // Copy descriptors before libdrm/kernel submission; NVK resets the count after it returns.
   struct exec_request req = *(const struct exec_request *)data;
   struct exec_push pushes[MAX_PUSHES];
   unsigned count = req.push_count < MAX_PUSHES ? req.push_count : MAX_PUSHES;
   if (count && req.push_ptr)
      memcpy(pushes, (const void *)(uintptr_t)req.push_ptr, count * sizeof(pushes[0]));
   else
      count = 0;

   int result = next_cmd(fd, command, data, size);
   struct timespec ts;
   clock_gettime(CLOCK_MONOTONIC, &ts);
   uint64_t ns = (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;

   pthread_mutex_lock(&lock);
   unsigned seq = calls++;
   if (seq < MAX_CALLS) {
      line("E %u %llu %d %u %u %u %u %d\n", seq,
           (unsigned long long)ns, fd, req.channel, req.push_count,
           req.wait_count, req.sig_count, result);
      for (unsigned i = 0; i < count; i++)
         line("P %u %u %016llx %u %08x\n", seq, i,
              (unsigned long long)pushes[i].va, pushes[i].va_len, pushes[i].flags);
   } else {
      lost_calls++;
   }
   pthread_mutex_unlock(&lock);
   return result;
}

__attribute__((destructor)) static void
close_trace(void)
{
   if (out_fd < 0)
      return;
   pthread_mutex_lock(&lock);
   line("Z %u %u %u %u\n", calls, lost_calls, lost_lines, bytes_written);
   close(out_fd);
   out_fd = -1;
   pthread_mutex_unlock(&lock);
}
