// SPDX-License-Identifier: GPL-3.0-only
// The C library calls ported engines make (WebKit's WTF and libpas, Mesa's util,
// ICU, CPython) beyond plain stdio: checked here so the shared sysroot keeps them.
// Each check reports through the C++ side's counter.
#include <dirent.h>
#include <fenv.h>
#include <getopt.h>
#include <libgen.h>
#include <math.h>
#include <pthread.h>
#include <pwd.h>
#include <sched.h>
#include <semaphore.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/uio.h>
#include <sys/utsname.h>
#include <threads.h>
#include <time.h>
#include <unistd.h>
#include <wctype.h>

typedef void (*check_fn)(const char *name, int ok);

static sem_t ready;
static pthread_barrier_t meet;
static void *worker(void *arg) {
  (void)arg;
  sem_post(&ready);
  pthread_barrier_wait(&meet);
  return 0;
}
static int c11_worker(void *arg) { return *(int *)arg * 2; }

void sysroot_more_checks(check_fn check) {
  char buf[32] = "ab";
  strncat(buf, "cdef", 2);
  char path[] = "/usr/lib/";
  check("strings: strncat, strlcpy, basename, strverscmp",
        strcmp(buf, "abcd") == 0 && strlcpy(buf, "hello world", 6) == 11 && strcmp(buf, "hello") == 0 &&
            strcmp(basename(path), "lib") == 0 && strverscmp("file9", "file10") < 0 && memmem("abcabcd", 7, "cd", 2));

  // Semaphores, barriers, a timed lock, a stack the GC can scan (pthread_getattr_np).
  sem_init(&ready, 0, 0);
  pthread_barrier_init(&meet, 0, 2);
  pthread_t t;
  pthread_create(&t, 0, worker, 0);
  sem_wait(&ready);
  pthread_attr_t attr;
  void *stack = 0;
  size_t stack_size = 0;
  int got_attr = pthread_getattr_np(t, &attr) == 0 && pthread_attr_getstack(&attr, &stack, &stack_size) == 0;
  pthread_barrier_wait(&meet);
  pthread_join(t, 0);
  pthread_mutex_t m = PTHREAD_MUTEX_INITIALIZER;
  struct timespec soon;
  clock_gettime(CLOCK_REALTIME, &soon);
  soon.tv_nsec += 20 * 1000 * 1000;
  if (soon.tv_nsec >= 1000000000) { soon.tv_sec++; soon.tv_nsec -= 1000000000; }
  pthread_mutex_lock(&m);
  int timed = pthread_mutex_timedlock(&m, &soon);
  pthread_mutex_unlock(&m);
  check("threads: semaphore, barrier, timedlock, getattr_np stack",
        got_attr && stack && stack_size >= 16 * 1024 && timed != 0);

  int in = 21, out = 0;
  thrd_t ct;
  check("C11 threads", thrd_create(&ct, c11_worker, &in) == thrd_success && thrd_join(ct, &out) == thrd_success && out == 42);

  struct sigaction act = {0}, old = {0};
  act.sa_handler = SIG_IGN;
  sigset_t set;
  sigemptyset(&set);
  sigaddset(&set, SIGUSR1);
  check("signals recorded", sigaction(SIGTERM, &act, 0) == 0 && sigaction(SIGTERM, 0, &old) == 0 &&
                                old.sa_handler == SIG_IGN && pthread_sigmask(SIG_BLOCK, &set, 0) == 0);

  feclearexcept(FE_ALL_EXCEPT);
  volatile double zero = 0.0;
  volatile double inf = 1.0 / zero;
  (void)inf;
  int flagged = fetestexcept(FE_DIVBYZERO) != 0;
  fesetround(FE_DOWNWARD);
  volatile double x = 2.5;
  int down = nearbyint(x) == 2.0 && fegetround() == FE_DOWNWARD;
  fesetround(FE_TONEAREST);
  check("fenv and math", flagged && down && ilogb(8.0) == 3 && exp10(2.0) == 100.0);

  unsigned char resident[2] = {0, 0};
  struct rusage ru;
  struct rlimit rl;
  check("mincore, getrusage, getrlimit",
        mincore((void *)((uintptr_t)buf & ~(uintptr_t)4095), 4096, resident) == 0 && resident[0] == 1 &&
            getrusage(RUSAGE_SELF, &ru) == 0 && getrlimit(RLIMIT_NOFILE, &rl) == 0 && rl.rlim_cur >= 256);

  struct passwd *pw = getpwuid(getuid());
  struct utsname u;
  check("user record and uname", pw && pw->pw_dir && getuid() != 0 && uname(&u) == 0 && strcmp(u.sysname, "SexOS") == 0);

  cpu_set_t cpus;
  check("CPU set", sched_getaffinity(0, sizeof cpus, &cpus) == 0 && CPU_COUNT(&cpus) == sysconf(_SC_NPROCESSORS_ONLN));

  char *argv[] = {"prog", "-v", "--level=3", "rest", 0};
  struct option longs[] = {{"level", required_argument, 0, 'l'}, {0, 0, 0, 0}};
  optind = 0;
  int v = getopt_long(4, argv, "v", longs, 0), l = getopt_long(4, argv, "v", longs, 0);
  check("getopt_long", v == 'v' && l == 'l' && strcmp(optarg, "3") == 0 && getopt_long(4, argv, "v", longs, 0) == -1 && optind == 3);

  FILE *f = fopen("cxxhello-lines.txt", "w");
  fputs("first\nsecond\n", f);
  fclose(f);
  f = fopen("cxxhello-lines.txt", "r");
  char *line = 0;
  size_t cap = 0;
  ssize_t n1 = getline(&line, &cap, f), n2 = getline(&line, &cap, f), n3 = getline(&line, &cap, f);
  fclose(f);
  int lines_ok = n1 == 6 && n2 == 7 && n3 == -1 && strcmp(line, "second\n") == 0;
  free(line);
  struct dirent **list = 0;
  int count = scandir(".", &list, 0, alphasort);
  int found = 0;
  for (int i = 0; i < count; i++) {
    found |= strcmp(list[i]->d_name, "cxxhello-lines.txt") == 0;
    free(list[i]);
  }
  free(list);
  remove("cxxhello-lines.txt");
  check("getline and scandir", lines_ok && found);

  struct iovec parts[2] = {{"", 0}, {"", 0}};
  char *text = 0;
  check("writev, asprintf, wctype", writev(1, parts, 2) == 0 && asprintf(&text, "%d-%s", 7, "x") == 3 && strcmp(text, "7-x") == 0 &&
                                         towupper(0xe4) == 0xc4 && iswblank(' '));
  free(text);
}
