/* Build on Void: cc -std=c11 -Wall -Wextra -Werror scaled_flip.c -o scaled_flip $(pkg-config --cflags --libs libdrm) */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <drm.h>
#include <drm_fourcc.h>
#include <drm_mode.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

enum { SOURCE_W = 1920, SOURCE_H = 1080, OUTPUT_W = 3840, OUTPUT_H = 2160 };

static uint64_t property(int fd, uint32_t id, uint32_t type, const char *name,
                         uint32_t *property_id)
{
    drmModeObjectProperties *props = drmModeObjectGetProperties(fd, id, type);
    uint64_t value = 0;
    *property_id = 0;
    if (!props)
        return 0;
    for (uint32_t i = 0; i < props->count_props; i++) {
        drmModePropertyRes *prop = drmModeGetProperty(fd, props->props[i]);
        if (prop && !strcmp(prop->name, name)) {
            *property_id = prop->prop_id;
            value = props->prop_values[i];
        }
        drmModeFreeProperty(prop);
        if (*property_id)
            break;
    }
    drmModeFreeObjectProperties(props);
    return value;
}

static int add(int fd, drmModeAtomicReq *req, uint32_t id, uint32_t type,
               const char *name, uint64_t value)
{
    uint32_t prop;
    property(fd, id, type, name, &prop);
    if (!prop || drmModeAtomicAddProperty(req, id, prop, value) < 0)
        return -1;
    return 0;
}

static int framebuffer(int fd, uint32_t *fb, unsigned pattern)
{
    struct drm_mode_create_dumb create = {
        .width = SOURCE_W, .height = SOURCE_H, .bpp = 32,
    };
    if (drmIoctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &create))
        return -1;
    struct drm_mode_map_dumb map = { .handle = create.handle };
    if (drmIoctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &map))
        return -1;
    uint8_t *pixels = mmap(NULL, create.size, PROT_READ | PROT_WRITE, MAP_SHARED,
                           fd, (off_t)map.offset);
    if (pixels == MAP_FAILED)
        return -1;
    for (unsigned y = 0; y < SOURCE_H; y++) {
        uint32_t *row = (void *)(pixels + y * create.pitch);
        for (unsigned x = 0; x < SOURCE_W; x++) {
            unsigned tile = ((x / 120) ^ (y / 120)) & 1;
            row[x] = tile ? (pattern ? 0x000040ff : 0x00ff4000) : 0x00080808;
        }
    }
    munmap(pixels, create.size);
    uint32_t handles[4] = { create.handle }, pitches[4] = { create.pitch }, offsets[4] = {0};
    printf("BUFFER pattern=%u handle=%u pitch=%u size=%llu\n",
           pattern, create.handle, create.pitch, (unsigned long long)create.size);
    return drmModeAddFB2(fd, SOURCE_W, SOURCE_H, DRM_FORMAT_XRGB8888,
                         handles, pitches, offsets, fb, 0);
}

static void flip_event(int fd, unsigned sequence, unsigned sec, unsigned usec, void *data)
{
    (void)fd;
    *(int *)data = 1;
    printf("FLIP_EVENT sequence=%u timestamp=%u.%06u\n", sequence, sec, usec);
}

static int commit(int fd, drmModeAtomicReq *req, const char *phase)
{
    int complete = 0;
    struct pollfd pfd = { .fd = fd, .events = POLLIN };
    drmEventContext ev = { .version = 2, .page_flip_handler = flip_event };
    if (drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_ALLOW_MODESET |
                            DRM_MODE_PAGE_FLIP_EVENT | DRM_MODE_ATOMIC_NONBLOCK, &complete))
        return -1;
    if (poll(&pfd, 1, 3000) != 1 || !(pfd.revents & POLLIN) ||
        drmHandleEvent(fd, &ev) || !complete)
        return -1;
    printf("%s\n", phase);
    return 0;
}

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (argc != 5) {
        fprintf(stderr, "usage: %s /dev/dri/cardN CONNECTOR CRTC PRIMARY_PLANE\n", argv[0]);
        return 2;
    }
    int fd = open(argv[1], O_RDWR | O_CLOEXEC);
    if (fd < 0 || drmSetMaster(fd) ||
        drmSetClientCap(fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1) ||
        drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1))
        goto fail;
    uint32_t conn = strtoul(argv[2], NULL, 10);
    uint32_t crtc = strtoul(argv[3], NULL, 10);
    uint32_t plane = strtoul(argv[4], NULL, 10), prop;
    drmModeConnector *connector = drmModeGetConnector(fd, conn);
    if (!connector || connector->connection != DRM_MODE_CONNECTED ||
        connector->connector_type != DRM_MODE_CONNECTOR_HDMIA ||
        property(fd, conn, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", &prop) || !prop ||
        property(fd, crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", &prop) || !prop ||
        property(fd, plane, DRM_MODE_OBJECT_PLANE, "type", &prop) != DRM_PLANE_TYPE_PRIMARY ||
        property(fd, plane, DRM_MODE_OBJECT_PLANE, "FB_ID", &prop) || !prop) {
        fprintf(stderr, "need connected HDMI-A, inactive CRTC and unused primary plane\n");
        return 1;
    }
    drmModeRes *resources = drmModeGetResources(fd);
    if (!resources)
        goto fail;
    int crtc_index = -1;
    for (int i = 0; i < resources->count_crtcs; i++) {
        if (resources->crtcs[i] == crtc) {
            crtc_index = i;
            break;
        }
    }
    drmModeFreeResources(resources);
    if (crtc_index < 0)
        goto fail;
    printf("CRTC id=%u index=%d\n", crtc, crtc_index);

    drmModeModeInfo *mode = NULL;
    for (int i = 0; i < connector->count_modes; i++) {
        drmModeModeInfo *m = &connector->modes[i];
        if (m->hdisplay == OUTPUT_W && m->vdisplay == OUTPUT_H &&
            m->vrefresh == 60 && m->clock == 594000 &&
            !(m->flags & DRM_MODE_FLAG_INTERLACE)) {
            mode = m;
            break;
        }
    }
    if (!mode) {
        fprintf(stderr, "missing EDID mode 3840x2160p60 at 594 MHz\n");
        return 1;
    }
    printf("MODE clock=%u h=%u,%u,%u,%u v=%u,%u,%u,%u flags=0x%x\n",
           mode->clock, mode->hdisplay, mode->hsync_start, mode->hsync_end, mode->htotal,
           mode->vdisplay, mode->vsync_start, mode->vsync_end, mode->vtotal, mode->flags);
    uint32_t fb[2], blob;
    drmModeAtomicReq *req = drmModeAtomicAlloc();
    if (!req || framebuffer(fd, &fb[0], 0) || framebuffer(fd, &fb[1], 1) ||
        drmModeCreatePropertyBlob(fd, mode, sizeof(*mode), &blob))
        goto fail;
#define CONN(name, value) add(fd, req, conn, DRM_MODE_OBJECT_CONNECTOR, name, value)
#define CRTC(name, value) add(fd, req, crtc, DRM_MODE_OBJECT_CRTC, name, value)
#define PLANE(name, value) add(fd, req, plane, DRM_MODE_OBJECT_PLANE, name, value)
    if (CONN("CRTC_ID", crtc) || CRTC("MODE_ID", blob) || CRTC("ACTIVE", 1) ||
        PLANE("CRTC_ID", crtc) || PLANE("FB_ID", fb[0]) ||
        PLANE("SRC_X", 0) || PLANE("SRC_Y", 0) ||
        PLANE("SRC_W", SOURCE_W << 16) || PLANE("SRC_H", SOURCE_H << 16) ||
        PLANE("CRTC_X", 0) || PLANE("CRTC_Y", 0) ||
        PLANE("CRTC_W", OUTPUT_W) || PLANE("CRTC_H", OUTPUT_H) ||
        drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_TEST_ONLY |
                            DRM_MODE_ATOMIC_ALLOW_MODESET, NULL))
        goto fail;
    printf("TEST_ONLY_OK fb_a=%u fb_b=%u\n", fb[0], fb[1]);
    if (commit(fd, req, "FIRST"))
        goto fail;
    drmModeAtomicSetCursor(req, 0);
    int failed = getchar() != 'B' || PLANE("FB_ID", fb[1]) || commit(fd, req, "SECOND");
    if (!failed)
        failed = getchar() != 'Q';
    drmModeAtomicSetCursor(req, 0);
    if (PLANE("FB_ID", 0) || PLANE("CRTC_ID", 0) || CONN("CRTC_ID", 0) ||
        CRTC("MODE_ID", 0) || CRTC("ACTIVE", 0) ||
        drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_ALLOW_MODESET, NULL))
        goto fail;
    drmModeAtomicFree(req);
    drmModeDestroyPropertyBlob(fd, blob);
    drmModeRmFB(fd, fb[0]);
    drmModeRmFB(fd, fb[1]);
    drmModeFreeConnector(connector);
    close(fd);
    puts("DISABLED");
    return failed;
fail:
    fprintf(stderr, "fixture stopped (errno=%d: %s)\n", errno, strerror(errno));
    return 1;
}
