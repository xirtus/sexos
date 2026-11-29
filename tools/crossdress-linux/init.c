/* Crossdress Linux L1 test init: the first Linux userspace program in a Drag VM.
 * Built static with no libc (gcc -static -nostdlib -O2), packed as /init in a newc
 * initramfs by scripts/crossdress_linux_initramfs.sh. Every line it prints goes through
 * the guest's own `syscall` instruction, so seeing them proves the kernel switched the
 * guest's SYSCALL MSRs (OP_VCPU_MSRS) and the guest's SWAPGS kept its own GS. */
typedef unsigned long u64;
static long sys(long n, long a, long b, long c) {
    long r;
    __asm__ volatile("syscall" : "=a"(r) : "a"(n), "D"(a), "S"(b), "d"(c) : "rcx", "r11", "memory");
    return r;
}
static long len(const char *s) { long n = 0; while (s[n]) n++; return n; }
static void say(const char *s) { sys(1, 1, (long)s, len(s)); }
static char *num(char *p, u64 v) {
    char t[24]; int n = 0;
    do { t[n++] = '0' + v % 10; v /= 10; } while (v);
    while (n) *p++ = t[--n];
    return p;
}
struct utsname { char f[6][65]; };

__attribute__((force_align_arg_pointer)) void _start(void) {
    /* The console: the kernel gave /init no fds without /dev/console in the initramfs. */
    long fd = sys(2, (long)"/dev/console", 2 /* O_RDWR */, 0);
    if (fd >= 0 && fd != 1) { sys(33, fd, 1, 0); sys(33, fd, 2, 0); }
    say("crossdress-linux: hello from Linux userspace in a Drag VM\n");
    long pid = sys(39, 0, 0, 0);
    u64 ok = 0;
    for (int i = 0; i < 10000; i++) if (sys(39, 0, 0, 0) == pid) ok++;
    struct utsname u;
    sys(63, (long)&u, 0, 0);
    long child = sys(57, 0, 0, 0); /* fork */
    if (child == 0) { say("crossdress-linux: child process runs\n"); sys(60, 7, 0, 0); }
    int status = 0;
    sys(61, child, (long)&status, 0); /* wait4 */
    char line[256], *p = line;
    const char *a = "crossdress-linux: userspace ok pid=";
    while (*a) *p++ = *a++;
    p = num(p, pid);
    a = " syscalls="; while (*a) *p++ = *a++;
    p = num(p, ok);
    a = " child_exit="; while (*a) *p++ = *a++;
    p = num(p, (status >> 8) & 0xFF);
    a = " kernel="; while (*a) *p++ = *a++;
    for (const char *r = u.f[2]; *r && p < line + 240; ) *p++ = *r++;
    *p++ = '\n'; *p = 0;
    say(line);
    sys(162, 0, 0, 0); /* sync */
    /* reboot(MAGIC1, MAGIC2, POWER_OFF): with no ACPI the kernel halts the CPU. */
#ifndef HOST_TEST
    sys(169, 0xfee1dead, 672274793, 0x4321FEDC);
    for (;;) sys(34, 0, 0, 0); /* pause */
#else
    sys(60, 0, 0, 0);
#endif
}
