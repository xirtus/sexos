// SPDX-License-Identifier: GPL-3.0-only
// The same tests as apps/bench, as a Linux program, so both systems can be timed on the
// same emulated or KVM machine. Build static and run as /init in an initramfs:
//   gcc -O2 -static -pthread -o init bench.c
// Each line:
//   [bench] name=... ops=... cycles=... per=...
//   [bench.metric] name=... value=... unit=...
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

static void add_metric(const char *name, double value, const char *unit) {
    printf("[bench.metric] name=%s value=%.3f unit=%s\n", name, value, unit);
    fflush(stdout);
}

static double now_monotonic_sec(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0.0;
    return (double)ts.tv_sec + (double)ts.tv_nsec * 1e-9;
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

// Configure loopback (127.0.0.1/8, UP) when running as PID 1 in a minimal initramfs.
static int bring_up_loopback(void) {
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) return -1;
    struct ifreq ifr;
    memset(&ifr, 0, sizeof(ifr));
    strncpy(ifr.ifr_name, "lo", IFNAMSIZ - 1);
    struct sockaddr_in *sin = (struct sockaddr_in *)&ifr.ifr_addr;
    sin->sin_family = AF_INET;
    sin->sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    (void)ioctl(fd, SIOCSIFADDR, &ifr);
    if (ioctl(fd, SIOCGIFFLAGS, &ifr) == 0) {
        ifr.ifr_flags |= (IFF_UP | IFF_RUNNING);
        (void)ioctl(fd, SIOCSIFFLAGS, &ifr);
    }
    close(fd);
    return 0;
}

struct tcp_client_arg {
    unsigned short port;
    size_t total_bytes;
};

static void *tcp_loopback_sender(void *arg) {
    struct tcp_client_arg *cfg = (struct tcp_client_arg *)arg;
    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (s < 0) return NULL;
    int one = 1;
    setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = cfg->port;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (connect(s, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        close(s);
        return NULL;
    }
    unsigned char *buf = malloc(64 * 1024);
    if (buf) {
        memset(buf, 0xA5, 64 * 1024);
        size_t sent = 0;
        while (sent < cfg->total_bytes) {
            size_t chunk = cfg->total_bytes - sent;
            if (chunk > 64 * 1024) chunk = 64 * 1024;
            ssize_t r = send(s, buf, chunk, 0);
            if (r <= 0) {
                if (r < 0 && errno == EINTR) continue;
                break;
            }
            sent += (size_t)r;
        }
        free(buf);
    }
    shutdown(s, SHUT_WR);
    close(s);
    return NULL;
}

static void bench_loopback_tcp(void) {
    if (bring_up_loopback() != 0) {
        printf("[bench.note] no loopback_tcp (af_inet unavailable)\n");
        return;
    }
    int srv = socket(AF_INET, SOCK_STREAM, 0);
    if (srv < 0) {
        printf("[bench.note] no loopback_tcp (socket failed)\n");
        return;
    }
    int one = 1;
    setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = 0;
    if (bind(srv, (struct sockaddr *)&addr, sizeof(addr)) != 0 || listen(srv, 4) != 0) {
        close(srv);
        printf("[bench.note] no loopback_tcp (bind/listen failed)\n");
        return;
    }
    socklen_t alen = sizeof(addr);
    if (getsockname(srv, (struct sockaddr *)&addr, &alen) != 0) {
        close(srv);
        return;
    }
    const size_t total_mib = 64;
    const size_t total_bytes = total_mib * MIB;
    struct tcp_client_arg cfg = { .port = addr.sin_port, .total_bytes = total_bytes };
    pthread_t th;
    if (pthread_create(&th, NULL, tcp_loopback_sender, &cfg) != 0) {
        close(srv);
        return;
    }
    int cli = accept(srv, NULL, NULL);
    unsigned char *buf = malloc(64 * 1024);
    size_t got = 0;
    double t0 = now_monotonic_sec();
    unsigned long c0 = __rdtsc();
    if (cli >= 0 && buf) {
        while (got < total_bytes) {
            ssize_t r = recv(cli, buf, 64 * 1024, 0);
            if (r <= 0) {
                if (r < 0 && errno == EINTR) continue;
                break;
            }
            got += (size_t)r;
        }
    }
    unsigned long c1 = __rdtsc();
    double dt = now_monotonic_sec() - t0;
    if (cli >= 0) close(cli);
    close(srv);
    pthread_join(th, NULL);
    free(buf);
    if (got == total_bytes && dt > 0.0) {
        add("loopback_tcp", total_mib, c1 - c0, "MiB");
        add_metric("loopback_tcp_mib_s", (double)total_mib / dt, "MiB/s");
    } else {
        printf("[bench.note] loopback_tcp incomplete got=%zu/%zu\n", got, total_bytes);
    }
}

static int read_proc_stat_intr(unsigned long long *intr_out) {
    FILE *f = fopen("/proc/stat", "r");
    if (!f) return -1;
    char line[256];
    int ok = -1;
    while (fgets(line, sizeof(line), f)) {
        if (strncmp(line, "intr ", 5) == 0) {
            unsigned long long total = 0;
            if (sscanf(line + 5, "%llu", &total) == 1) {
                *intr_out = total;
                ok = 0;
            }
            break;
        }
    }
    fclose(f);
    return ok;
}

static void bench_idle_wakeups(void) {
    unsigned long long i0 = 0, i1 = 0;
    if (read_proc_stat_intr(&i0) != 0) {
        printf("[bench.note] no /proc/stat for idle_wakeups_per_s\n");
        return;
    }
    double t0 = now_monotonic_sec();
    struct timespec req = { .tv_sec = 1, .tv_nsec = 0 };
    nanosleep(&req, NULL);
    double dt = now_monotonic_sec() - t0;
    if (read_proc_stat_intr(&i1) == 0 && dt > 0.0 && i1 >= i0) {
        add_metric("idle_wakeups_per_s", (double)(i1 - i0) / dt, "wakeups/s");
    }
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "--noop") == 0) {
        return 0;
    }

    // Cycles and kernel boot time from power-on to the first instruction of /init.
    unsigned long boot = __rdtsc();
    struct timespec bt;
    double boot_ms = 0.0;
    if (clock_gettime(CLOCK_BOOTTIME, &bt) == 0) {
        boot_ms = (double)bt.tv_sec * 1000.0 + (double)bt.tv_nsec * 1e-6;
    }
    mount("devtmpfs", "/dev", "devtmpfs", 0, 0);
    mount("tmpfs", "/tmp", "tmpfs", 0, 0);
    mount("proc", "/proc", "proc", 0, 0);
    // The stock kernel builds NVMe as modules: load any the initramfs carries, in order.
    const char *mods[] = {"/mods/nvme-keyring.ko", "/mods/nvme-auth.ko", "/mods/nvme-core.ko", "/mods/nvme.ko"};
    for (int i = 0; i < 4; i++) { int m = open(mods[i], O_RDONLY); if (m >= 0) { syscall(SYS_finit_module, m, "", 0); close(m); } }
    unsigned long n, t;
    add("boot_to_init", 1, boot, "boot");
    if (boot_ms > 0.0) add_metric("boot_to_init_ms", boot_ms, "ms");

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
    for (int i = 0; i < 100 && fd < 0; i++) { fd = open(disk, O_RDWR); if (fd < 0) usleep(100000); }
    if (fd >= 0) {
        t = __rdtsc();
        for (int off = 0; off < 4 * MIB; off += 64 * 1024) pwrite(fd, big + off, 64 * 1024, 64 * MIB + off);
        fsync(fd);
        add("file_write", 4, __rdtsc() - t, "MiB");
        unsigned char *rd = malloc(4 * MIB);
        posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED);
        t = __rdtsc();
        for (int off = 0; off < 4 * MIB; off += 64 * 1024) pread(fd, rd + off, 64 * 1024, 64 * MIB + off);
        add("file_read", 4, __rdtsc() - t, "MiB");
        free(rd);
        close(fd);
        // One 4 KiB block straight from the device, past every cache: read latency.
        int direct = open(disk, O_RDONLY | O_DIRECT);
        void *block = NULL;
        if (posix_memalign(&block, 4096, 4096) == 0 && direct >= 0) {
            n = 256; t = __rdtsc();
            for (unsigned long i = 0; i < n; i++) pread(direct, block, 4096, (off_t)((i * 7919) % 16384) * 4096);
            add("disk_read_4k", n, __rdtsc() - t, "read");
            close(direct);
        }
        free(block);
    } else printf("[bench.note] no %s\n", disk);

    fd = open("/tmp/bench.dat", O_CREAT | O_RDWR | O_TRUNC, 0644);
    t = __rdtsc();
    for (int off = 0; off < 4 * MIB; off += 64 * 1024) write(fd, big + off, 64 * 1024);
    fsync(fd);
    add("tmpfs_write", 4, __rdtsc() - t, "MiB");

    // 256 scattered 4 KiB file reads matching apps/bench file_read_4k.
    unsigned char page_buf[4096];
    n = 256; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) {
        off_t at = (off_t)((i * 7919) % 1024) * 4096;
        (void)pread(fd, page_buf, 4096, at);
    }
    add("file_read_4k", n, __rdtsc() - t, "read");
    close(fd);

    // File create + close + unlink latency.
    n = 500; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) {
        char path[64];
        snprintf(path, sizeof(path), "/tmp/bench_c_%lu", i);
        int cfd = open(path, O_CREAT | O_WRONLY | O_TRUNC, 0644);
        if (cfd >= 0) close(cfd);
        unlink(path);
    }
    add("file_create", n, __rdtsc() - t, "op");

    struct stat st;
    n = 500; t = __rdtsc();
    for (unsigned long i = 0; i < n; i++) stat("/tmp/bench.dat", &st);
    add("file_stat", n, __rdtsc() - t, "call");

    // Minimal Linux process spawn (fork + exec /init --noop + waitpid).
    {
        n = 20;
        double t0 = now_monotonic_sec();
        t = __rdtsc();
        for (unsigned long i = 0; i < n; i++) {
            pid_t p = fork();
            if (p == 0) {
                execl("/init", "/init", "--noop", (char *)NULL);
                _exit(127);
            }
            if (p > 0) waitpid(p, NULL, 0);
        }
        unsigned long cyc = __rdtsc() - t;
        double dt_ms = (now_monotonic_sec() - t0) * 1000.0;
        add("proc_spawn", n, cyc, "spawn");
        if (dt_ms > 0.0) add_metric("proc_spawn_ms", dt_ms / (double)n, "ms");
    }

    // Loopback TCP throughput (127.0.0.1, 64 MiB stream).
    bench_loopback_tcp();

    // Idle wakeups per second over a 1s quiet window.
    bench_idle_wakeups();

    printf("[bench.done]\n"); fflush(stdout);
    sync();
    reboot(RB_POWER_OFF);
    return 0;
}
