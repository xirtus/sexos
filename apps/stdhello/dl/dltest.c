// SPDX-License-Identifier: GPL-3.0-only
// A shared object for stdhello's dlopen checks (apps/stdhello/build.rs builds it for
// SexOS programs; the program writes it into its folder and loads it from there). It
// has what a real one has: imports from the program's library and from the program,
// data that needs relocating, thread-local variables, a constructor and a destructor.
typedef unsigned long size_t;

long sys_write(int fd, const void *buf, size_t len); // the program's library (sex-std)
void *memcpy(void *to, const void *from, size_t n);
int host_twice(int value);                           // the program itself (dl::provide)
void host_note(int value);

static __thread int counter = 5; // starts from the library's template on each thread
static __thread int untouched;   // starts as zero
static int built;
static const char *const words[] = { "alpha", "beta" };

int shared = 40;

// The call keeps the compiler from working the constructor out ahead of time.
__attribute__((constructor)) static void make(void) { host_note(1); built = 7; }
__attribute__((destructor)) static void unmake(void) { host_note(99); }

int dl_add(int a, int b) { return a + b + shared - 40; }
int dl_built(void) { return built; }
int dl_next(void) { return ++counter + untouched; }
const char *dl_word(int i) { return words[i & 1]; }
int dl_twice(int value) { return host_twice(value); }
void dl_copy(void *to, const void *from, size_t n) { memcpy(to, from, n); }
long dl_say(void) { static const char text[] = "from the library\n"; return sys_write(1, text, sizeof text - 1); }
