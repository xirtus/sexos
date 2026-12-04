// SPDX-License-Identifier: GPL-3.0-only
// The same tests as apps/bench, as a Linux program, so both systems can be timed on the
// same emulated machine. Build static and run as /init in an initramfs:
//   gcc -O2 -static -pthread -o init bench.c
// Each line: [bench] name=... ops=... cycles=... per=...
// Additional scoreboard lines: [bench.metric], [bench.tcp], [bench.idle].
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <net/if.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <x86intrin.h>

#define MIB (1024 * 1024)

static void add(const char *name, unsigned long ops, unsigned long cycles, const char *unit) {
    printf("[bench] name=%s ops=%lu cycles=%lu per=%s\n", name, ops, cycles / (ops ? ops : 1), unit);
    fflush(stdout);
}

static uint64_t monotonic_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

// Two threads taking turns on one futex word: the cheapest blocking hand-off Linux has.
static atomic_int turn;
static void futex_wait(atomic_int *w, int v) { syscall(SYS_futex, w, FUTEX_WAIT_PRIVATE, v, 0, 0, 0); }
static void futex_wake(atomic_int *w) { syscall(SYS_futex, w, FUTEX_WAKE_PRIVATE, 1, 0, 0, 0); }
static void *futex_partner(void *arg) {
    unsigned long n = (unsigned long)arg;
    for (unsigned long i = 0; i < n; i++) {
        while (atomic_load(&turn) != 1) futex_wait(&turn, 0);
        atomic_store(&turn, 0); futex_wake(&turn);
    }
    return 0;
}

struct tcp_sender_arg {
    uint16_t port;
    size_t total_bytes;
    int status;
};

static int bring_up_loopback(void) {
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) return -1;
    struct ifreq ifr;
    memset(&ifr, 0, sizeof(ifr));
    strncpy(ifr.ifr_name, "lo", IFNAMSIZ - 1);
    if (ioctl(fd, SIOCGIFFLAGS, &ifr) == 0) {
        ifr.ifr_flags |= IFF_UP | IFF_RUNNING;
        ioctl(fd, SIOCSIFFLAGS, &ifr);
    }
    close(fd);
    return 0;
}

static void *tcp_sender(void *arg) {
    struct tcp_sender_arg *a = (struct tcp_sender_arg *)arg;
    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (s < 0) { a->status = -1; return 0; }
    int one = 1;
    setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons(a->port);
    if (connect(s, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        close(s);
        a->status = -2;
        return 0;
    }
    size_t chunk = 32 * 1024;
    unsigned char *buf = malloc(chunk);
    if (!buf) { close(s); a->status = -3; return 0; }
    memset(buf, 0xA5, chunk);
    size_t sent = 0;
    while (sent < a->total_bytes) {
        size_t want = a->total_bytes - sent;
        if (want > chunk) want = chunk;
        ssize_t n = send(s, buf, want, 0);
        if (n <= 0) {
            if (n < 0 && errno == EINTR) continue;
            a->status = -4;
            break;
        }
        sent += (size_t)n;
    }
    free(buf);
    shutdown(s, SHUT_WR);
    close(s);
    return 0;
}

static void bench_tcp_loopback(void) {
    bring_up_loopback();
    int lfd = socket(AF_INET, SOCK_STREAM, 0);
    if (lfd < 0) { printf("[bench.note] tcp socket failed\n"); return; }
    int one = 1;
    setsockopt(lfd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = 0;
    if (bind(lfd, (struct sockaddr *)&addr, sizeof(addr)) != 0 || listen(lfd, 4) != 0) {
        printf("[bench.note] tcp bind/listen failed\n");
        close(lfd);
        return;
    }
    socklen_t alen = sizeof(addr);
    if (getsockname(lfd, (struct sockaddr *)&addr, &alen) != 0) {
        close(lfd);
        return;
    }
    const size_t total = 16 * MIB;
    struct tcp_sender_arg sarg = { ntohs(addr.sin_port), total, 0 };
    pthread_t th;
    if (pthread_create(&th, NULL, tcp_sender, &sarg) != 0) {
        close(lfd);
        return;
    }
    int cfd = accept(lfd, NULL, NULL);
    if (cfd < 0) {
        pthread_join(th, NULL);
        close(lfd);
        return;
    }
    size_t chunk = 32 * 1024;
    unsigned char *rx = malloc(chunk);
    size_t got = 0;
    unsigned long t0_tsc = __rdtsc();
    uint64_t t0_ns = monotonic_ns();
    while (rx && got < total) {
        ssize_t n = recv(cfd, rx, chunk, 0);
        if (n <= 0) {
            if (n < 0 && errno == EINTR) continue;
            break;
        }
        got += (size_t)n;
    }
    uint64_t elapsed_ns = monotonic_ns() - t0_ns;
    unsigned long elapsed_cycles = __rdtsc() - t0_tsc;
    free(rx);
    close(cfd);
    close(lfd);
    pthread_join(th, NULL);
    if (got == total && sarg.status == 0) {
        if (elapsed_ns == 0) elapsed_ns = 1;
        uint64_t elapsed_ms = (elapsed_ns + 500000ULL) / 1000000ULL;
        if (elapsed_ms == 0) elapsed_ms = 1;
        // MiB/s scaled x100 using nanosecond precision so fast KVM loopback stays accurate.
        uint64_t mib = total / MIB;
        uint64_t mib_s_x100 = (mib * 100000000000ULL) / elapsed_ns;
        add("tcp_loopback", mib, elapsed_cycles, "MiB");
        printf("[bench.tcp] bytes=%zu elapsed_ms=%llu mib_s_x100=%llu\n",
               total, (unsigned long long)elapsed_ms, (unsigned long long)mib_s_x100);
        fflush(stdout);
    } else {
        printf("[bench.note] tcp_loopback incomplete got=%zu status=%d\n", got, sarg.status);
    }
}

static unsigned long long read_proc_stat_intr(void) {
    FILE *f = fopen("/proc/stat", "r");
    if (!f) return 0;
    char line[512];
    unsigned long long intr = 0;
    while (fgets(line, sizeof(line), f)) {
        if (strncmp(line, "intr ", 5) == 0) {
            intr = strtoull(line + 5, NULL, 10);
            break;
        }
    }
    fclose(f);
    return intr;
}

static void bench_idle_wakeups(void) {
    struct timespec settle = { 0, 200000000L };
    nanosleep(&settle, NULL);
    unsigned long long before = read_proc_stat_intr();
    uint64_t t0_ns = monotonic_ns();
    struct timespec window = { 2, 0 };
    nanosleep(&window, NULL);
    uint64_t elapsed_ns = monotonic_ns() - t0_ns;
    unsigned long long after = read_proc_stat_intr();
    if (elapsed_ns == 0) elapsed_ns = 1;
    unsigned long long delta = after >= before ? (after - before) : 0;
    uint64_t elapsed_ms = (elapsed_ns + 500000ULL) / 1000000ULL;
    if (elapsed_ms == 0) elapsed_ms = 1;
    unsigned long long wakeups_x100 = (unsigned long long)(((unsigned __int128)delta * 100000000000ULL) / elapsed_ns);
    printf("[bench.idle] elapsed_ms=%llu intr_delta=%llu wakeups_per_s_x100=%llu\n",
           (unsigned long long)elapsed_ms, delta, wakeups_x100);
    fflush(stdout);
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "--noop") == 0) return 0;

    // Cycles from power-on to the first instruction of the first program.
    unsigned long boot = __rdtsc();
    // Wall-clock marker for run_kvm.py, written before any setup work (mounts, NVMe modules).
    static const char entry[] = "[bench.init_entry]\n";
    (void)!write(1, entry, sizeof(entry) - 1);
    mount("devtmpfs", "/dev", "devtmpfs", 0, 0);
    mount("tmpfs", "/tmp", "tmpfs", 0, 0);
    mount("proc", "/proc", "proc", 0, 0);
    // The stock kernel builds NVMe as modules: load any the initramfs carries, in order.
    const char *mods[] = {"/mods/nvme-keyring.ko", "/mods/nvme-auth.ko", "/mods/nvme-core.ko", "/mods/nvme.ko"};
    for (int i = 0; i < 4; i++) { int m = open(mods[i], O_RDONLY); if (m >= 0) { syscall(SYS_finit_module, m, "", 0); close(m); } }
    unsigned long n, t;
    add("boot_to_init", 1, boot, "boot");
    n = 20000; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) syscall(SYS_getppid);
    add("null_syscall", n, __rdtsc() - t, "call");

    // What a protection-key switch costs on this machine (SexOS does three per call).
    // Needs PKU in the CPU and kernel; skipped otherwise.
    unsigned int a, b, c, d;
    __asm__ volatile("cpuid" : "=a"(a), "=b"(b), "=c"(c), "=d"(d) : "a"(7), "c"(0));
    if (c & (1u << 4)) {  // OSPKE: the kernel turned keys on
        n = 2000; t = __rdtsc();
        for (unsigned long i = 0; i < n; i++) __asm__ volatile("wrpkru" :: "a"(0), "c"(0), "d"(0));
        add("wrpkru", n, __rdtsc() - t, "write");
    } else printf("[bench.note] no OSPKE\n");

    n = 2000; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) sched_yield();
    add("yield", n, __rdtsc() - t, "yield");

    // One byte to another process through a pipe and one byte back: the round trip a
    // SexOS call and reply replaces (ipc_roundtrip).
    int there[2], back[2];
    if (pipe(there) == 0 && pipe(back) == 0) {
        pid_t child = fork();
        if (child == 0) {
            close(there[1]); close(back[0]);
            char ch;
            while (read(there[0], &ch, 1) == 1) write(back[1], &ch, 1);
            _exit(0);
        }
        close(there[0]); close(back[1]);
        char ch = 'x';
        n = 2000; t = __rdtsc();
        for (unsigned long i = 0; i < n; i++) { write(there[1], &ch, 1); read(back[0], &ch, 1); }
        add("ipc_roundtrip", n, __rdtsc() - t, "trip");
        close(there[1]);
        waitpid(child, NULL, 0);
    }

    // The same round trip over a Unix socket pair, and between two threads on a futex.
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0) {
        pid_t child = fork();
        if (child == 0) { close(sv[0]); char ch; while (read(sv[1], &ch, 1) == 1) write(sv[1], &ch, 1); _exit(0); }
        close(sv[1]);
        char ch = 'x';
        n = 2000; t = __rdtsc();
        for (unsigned long i = 0; i < n; i++) { write(sv[0], &ch, 1); read(sv[0], &ch, 1); }
        add("unix_roundtrip", n, __rdtsc() - t, "trip");
        close(sv[0]); waitpid(child, NULL, 0);
    }
    {
        pthread_t th; n = 2000;
        atomic_store(&turn, 0);
        pthread_create(&th, 0, futex_partner, (void *)n);
        t = __rdtsc();
        for (unsigned long i = 0; i < n; i++) {
            atomic_store(&turn, 1); futex_wake(&turn);
            while (atomic_load(&turn) != 0) futex_wait(&turn, 1);
        }
        add("futex_roundtrip", n, __rdtsc() - t, "trip");
        pthread_join(th, 0);
    }

    t = __rdtsc();
    unsigned char *big = malloc(32 * MIB);
    memset(big, 1, 32 * MIB);
    add("alloc_touch", 32, __rdtsc() - t, "MiB");
    unsigned char *copy = malloc(8 * MIB); memset(copy, 0, 8 * MIB);
    t = __rdtsc();
    for (int i = 0; i < 4; i++) memcpy(copy, big + i * MIB, 8 * MIB);
    add("memcpy", 32, __rdtsc() - t, "MiB");

    // Files on the same kind of disk SexOS uses (NVMe), raw, so no filesystem is
    // needed in the initramfs; and on tmpfs, which is what Linux programs usually hit.
    const char *disk = "/dev/nvme0n1";
    int fd = -1;
    for (int i = 0; i < 20 && fd < 0; i++) { fd = open(disk, O_RDWR); if (fd < 0) usleep(100000); }
    if (fd >= 0) {
        t = __rdtsc();
        for (int off = 0; off < 4 * MIB; off += 64 * 1024) pwrite(fd, big + off, 64 * 1024, 64 * MIB + off);
        fsync(fd);
        add("file_write", 4, __rdtsc() - t, "MiB");
        unsigned char *back = malloc(4 * MIB);
        posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED);
        t = __rdtsc();
        for (int off = 0; off < 4 * MIB; off += 64 * 1024) pread(fd, back + off, 64 * 1024, 64 * MIB + off);
        add("file_read", 4, __rdtsc() - t, "MiB");
        close(fd);
        // One 4 KiB block straight from the device, past every cache: read latency.
        int direct = open(disk, O_RDONLY | O_DIRECT);
        void *block; posix_memalign(&block, 4096, 4096);
        if (direct >= 0) {
            n = 256; t = __rdtsc();
            for (unsigned long i = 0; i < n; i++) pread(direct, block, 4096, (off_t)((i * 7919) % 16384) * 4096);
            add("disk_read_4k", n, __rdtsc() - t, "read");
            close(direct);
        }
    } else printf("[bench.note] no %s\n", disk);

    fd = open("/tmp/bench.dat", O_CREAT | O_RDWR | O_TRUNC, 0644);
    t = __rdtsc();
    for (int off = 0; off < 4 * MIB; off += 64 * 1024) write(fd, big + off, 64 * 1024);
    fsync(fd);
    add("tmpfs_write", 4, __rdtsc() - t, "MiB");
    // 256 scattered 4 KiB reads from the file (page-cached, matching apps/bench file_read_4k).
    unsigned char blk[4096];
    n = 256; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) pread(fd, blk, 4096, (off_t)((i * 7919) % 1024) * 4096);
    add("file_read_4k", n, __rdtsc() - t, "read");
    close(fd);

    struct stat st;
    n = 500; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) stat("/tmp/bench.dat", &st);
    add("file_stat", n, __rdtsc() - t, "call");

    // 64 file creates on tmpfs, cleaned up outside the timed loop (matching apps/bench file_create).
    n = 64; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) {
        char path[32];
        snprintf(path, sizeof(path), "/tmp/bc_%02lu", i);
        int cfd = open(path, O_CREAT | O_EXCL | O_RDWR, 0644);
        if (cfd >= 0) close(cfd);
    }
    add("file_create", n, __rdtsc() - t, "call");
    for (unsigned long i = 0; i < n; i++) {
        char path[32];
        snprintf(path, sizeof(path), "/tmp/bc_%02lu", i);
        unlink(path);
    }

    // Headless app launch baseline: fork + execve static ELF (/init --noop) + waitpid.
    {
        char *noop_argv[] = { "/init", "--noop", NULL };
        char *noop_envp[] = { NULL };
        n = 32;
        uint64_t t0_ns = monotonic_ns();
        t = __rdtsc();
        for (unsigned long i = 0; i < n; i++) {
            pid_t child = fork();
            if (child == 0) {
                execve("/init", noop_argv, noop_envp);
                _exit(127);
            }
            if (child > 0) waitpid(child, NULL, 0);
        }
        unsigned long dt_tsc = __rdtsc() - t;
        uint64_t dt_ns = monotonic_ns() - t0_ns;
        add("app_launch", n, dt_tsc, "launch");
        // Average launch time in ms scaled x100 (e.g. 125 = 1.25 ms).
        uint64_t avg_ms_x100 = (dt_ns / n) / 10000ULL;
        printf("[bench.metric] name=app_launch_ms_x100 value=%llu\n", (unsigned long long)avg_ms_x100);
        fflush(stdout);
    }

    // Loopback TCP throughput (127.0.0.1, 16 MiB).
    bench_tcp_loopback();

    // Idle wakeups per second (/proc/stat intr delta over 2 s idle sleep).
    bench_idle_wakeups();

    printf("[bench.done]\n"); fflush(stdout);
    sync();
    reboot(RB_POWER_OFF);
    return 0;
}
