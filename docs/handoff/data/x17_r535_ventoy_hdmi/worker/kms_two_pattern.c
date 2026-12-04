// Bounded, unattended GA104 HDMI modeset/flip probe. No GPU register writes.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/select.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <xf86drm.h>
#include <xf86drmMode.h>
#include <drm_fourcc.h>

struct surface { uint32_t handle, pitch, size, fb; void *map; };
static volatile int flipped;

static void event_flip(int fd, unsigned frame, unsigned sec, unsigned usec, void *data)
{
    (void)fd; (void)frame; (void)sec; (void)usec; (void)data;
    flipped = 1;
}
static int marker(const char *dir, const char *name, const char *text)
{
    char path[PATH_MAX];
    snprintf(path, sizeof(path), "%s/%s", dir, name);
    FILE *f = fopen(path, "w");
    if (!f) return -1;
    fputs(text, f);
    return fclose(f);
}
static uint64_t now_ns(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + ts.tv_nsec;
}
static uint64_t fnv64(const void *p, size_t n)
{
    const uint8_t *bytes=p;
    uint64_t v=UINT64_C(0xcbf29ce484222325);
    for (size_t i=0;i<n;i++) { v^=bytes[i]; v*=UINT64_C(0x100000001b3); }
    return v;
}
static void log_crtc(int fd,uint32_t id,const char *phase,FILE *log)
{
    drmModeCrtc *c=drmModeGetCrtc(fd,id);
    if (!c) { fprintf(log,"%s_crtc_read_errno=%d\n",phase,errno); return; }
    fprintf(log,"%s_crtc_fb=%u %s_crtc_mode_valid=%d %s_crtc_xy=%u,%u\n",
            phase,c->buffer_id,phase,c->mode_valid,phase,c->x,c->y);
    drmModeFreeCrtc(c);
}
static int create_surface(int fd, uint32_t w, uint32_t h, struct surface *s)
{
    struct drm_mode_create_dumb c = { .width=w, .height=h, .bpp=32 };
    struct drm_mode_map_dumb m = {0};
    uint32_t handles[4] = {0}, pitches[4] = {0}, offsets[4] = {0};
    if (drmIoctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &c)) return -1;
    s->handle=c.handle; s->pitch=c.pitch; s->size=c.size;
    handles[0]=c.handle; pitches[0]=c.pitch;
    if (drmModeAddFB2(fd,w,h,DRM_FORMAT_XRGB8888,handles,pitches,offsets,&s->fb,0)) return -1;
    m.handle=c.handle;
    if (drmIoctl(fd,DRM_IOCTL_MODE_MAP_DUMB,&m)) return -1;
    s->map=mmap(NULL,c.size,PROT_READ|PROT_WRITE,MAP_SHARED,fd,m.offset);
    return s->map==MAP_FAILED ? -1:0;
}
static void fill_surface(struct surface *s, uint32_t w, uint32_t h, int which)
{
    for (uint32_t y=0; y<h; y++) {
        uint32_t *row=(uint32_t *)((uint8_t *)s->map + (size_t)y*s->pitch);
        for (uint32_t x=0; x<w; x++) {
            int tile=((x/120)+(y/120))&1;
            row[x] = which ? (tile ? 0x00ffff00 : 0x0000ff00)
                           : (tile ? 0x000000ff : 0x00ff0000);
        }
    }
    msync(s->map,s->size,MS_SYNC);
}
static int save_edid(int fd, drmModeConnector *conn, const char *dir, FILE *log)
{
    for (int i=0; i<conn->count_props; i++) {
        drmModePropertyPtr p=drmModeGetProperty(fd,conn->props[i]);
        if (!p) continue;
        if (!strcmp(p->name,"EDID") && conn->prop_values[i]) {
            drmModePropertyBlobPtr b=drmModeGetPropertyBlob(fd,conn->prop_values[i]);
            if (b) {
                char path[PATH_MAX];
                snprintf(path,sizeof(path),"%s/edid.bin",dir);
                FILE *o=fopen(path,"wb");
                if (o) { fwrite(b->data,1,b->length,o); fclose(o); }
                fprintf(log,"edid_bytes=%u edid_blob_id=%"PRIu64"\n",b->length,conn->prop_values[i]);
                drmModeFreePropertyBlob(b);
                drmModeFreeProperty(p);
                return o ? 0:-1;
            }
        }
        drmModeFreeProperty(p);
    }
    fprintf(log,"edid_bytes=0\n");
    return -1;
}
static uint32_t choose_crtc(int fd, drmModeRes *r, drmModeConnector *c)
{
    drmModeEncoder *e = c->encoder_id ? drmModeGetEncoder(fd,c->encoder_id):NULL;
    if (e && e->crtc_id) { uint32_t id=e->crtc_id; drmModeFreeEncoder(e); return id; }
    if (e) drmModeFreeEncoder(e);
    for (int j=0;j<c->count_encoders;j++) {
        e=drmModeGetEncoder(fd,c->encoders[j]);
        if (!e) continue;
        for (int i=0;i<r->count_crtcs;i++) if (e->possible_crtcs & (1u<<i)) {
            uint32_t id=r->crtcs[i]; drmModeFreeEncoder(e); return id;
        }
        drmModeFreeEncoder(e);
    }
    return 0;
}
int main(int argc,char **argv)
{
    if (argc!=4) { fprintf(stderr,"usage: %s /dev/dri/cardN FIFO OUTPUT_DIR\n",argv[0]); return 2; }
    const char *card=argv[1], *fifo=argv[2], *dir=argv[3];
    int fd=open(card,O_RDWR|O_CLOEXEC);
    if (fd<0) { perror("open card"); return 3; }
    char path[PATH_MAX]; snprintf(path,sizeof(path),"%s/probe.txt",dir);
    FILE *log=fopen(path,"w"); if (!log) return 4;
    fprintf(log,"card=%s pid=%ld start_monotonic_ns=%"PRIu64"\n",card,(long)getpid(),now_ns());
    int already_master=drmIsMaster(fd);
    int master=already_master ? 0:drmSetMaster(fd);
    fprintf(log,"drm_already_master=%d drm_set_master_ret=%d errno=%d\n",
            already_master,master,master?errno:0);
    if (master) { fflush(log); return 22; }
    drmModeRes *r=drmModeGetResources(fd);
    if (!r) { fprintf(log,"error=get_resources errno=%d\n",errno); return 5; }
    fprintf(log,"resources_connectors=%d resources_crtcs=%d resources_encoders=%d\n",
            r->count_connectors,r->count_crtcs,r->count_encoders);
    drmModeConnector *c=NULL;
    for (int i=0;i<r->count_connectors;i++) {
        drmModeConnector *q=drmModeGetConnector(fd,r->connectors[i]);
        if (!q) { fprintf(log,"connector[%d]_get_errno=%d\n",i,errno); continue; }
        fprintf(log,"connector[%d]_id=%u type=%u type_id=%u connection=%u modes=%d encoder=%u\n",
                i,q->connector_id,q->connector_type,q->connector_type_id,
                q->connection,q->count_modes,q->encoder_id);
        if ((q->connector_type==DRM_MODE_CONNECTOR_HDMIA ||
             q->connector_type==DRM_MODE_CONNECTOR_HDMIB) &&
            q->connection==DRM_MODE_CONNECTED && q->count_modes) { c=q; break; }
        drmModeFreeConnector(q);
    }
    if (!c) {
        const char *why=r->count_connectors ? "SKIP_NO_SINK" : "SKIP_NO_CONNECTORS";
        fprintf(log,"status=%s\n",why); fflush(log);
        marker(dir,r->count_connectors ? "no-sink" : "no-connectors",why);
        return 10;
    }
    fprintf(log,"connector_id=%u type=%u type_id=%u status=connected encoder_id=%u modes=%d\n",
            c->connector_id,c->connector_type,c->connector_type_id,c->encoder_id,c->count_modes);
    if (save_edid(fd,c,dir,log)) { fprintf(log,"error=edid_missing\n"); return 11; }
    drmModeModeInfo *mode=NULL;
    uint64_t best_delta=UINT64_MAX, selected_millihz=0;
    for (int i=0;i<c->count_modes;i++) {
        drmModeModeInfo *m=&c->modes[i];
        uint64_t mhz=m->htotal && m->vtotal ?
          (uint64_t)m->clock*1000000ULL/(m->htotal*m->vtotal):0;
        fprintf(log,"supported_mode[%d]=%s %ux%u clock_khz=%u htotal=%u vtotal=%u refresh_millihz=%"PRIu64" flags=0x%x type=0x%x\n",
                i,m->name,m->hdisplay,m->vdisplay,m->clock,m->htotal,m->vtotal,mhz,m->flags,m->type);
        if (m->hdisplay==1920 && m->vdisplay==1080 &&
            !(m->flags & DRM_MODE_FLAG_INTERLACE) && m->vscan<=1) {
            uint64_t delta=mhz>60000?mhz-60000:60000-mhz;
            if (delta<best_delta) { mode=m; best_delta=delta; selected_millihz=mhz; }
        }
    }
    if (!mode || best_delta>1000) { fprintf(log,"status=SKIP_NO_1080P60\n"); fflush(log); marker(dir,"unsupported","SKIP_NO_1080P60\n"); return 12; }
    uint32_t crtc=choose_crtc(fd,r,c);
    if (!crtc) { fprintf(log,"error=no_crtc\n"); return 13; }
    fprintf(log,"selected_crtc=%u selected_mode=%s refresh_millihz=%"PRIu64" clock_khz=%u htotal=%u vtotal=%u flags=0x%x\n",
            crtc,mode->name,selected_millihz,mode->clock,mode->htotal,mode->vtotal,mode->flags);
    struct surface a={0},b={0};
    if (create_surface(fd,mode->hdisplay,mode->vdisplay,&a) ||
        create_surface(fd,mode->hdisplay,mode->vdisplay,&b)) {
        fprintf(log,"error=dumb_buffer errno=%d\n",errno); return 14;
    }
    fill_surface(&a,mode->hdisplay,mode->vdisplay,0);
    fill_surface(&b,mode->hdisplay,mode->vdisplay,1);
    fprintf(log,"pattern_a=red_blue_checker pattern_b=green_yellow_checker width=%u height=%u pitch_a=%u pitch_b=%u fb_a=%u fb_b=%u\n",
            mode->hdisplay,mode->vdisplay,a.pitch,b.pitch,a.fb,b.fb);
    fprintf(log,"pattern_a_fnv64=%016"PRIx64" pattern_b_fnv64=%016"PRIx64" pattern_bytes_a=%u pattern_bytes_b=%u\n",
            fnv64(a.map,a.size),fnv64(b.map,b.size),a.size,b.size);
    fflush(log);
    marker(dir,"ready","ready\n");
    int ctl=open(fifo,O_RDWR|O_CLOEXEC);
    if (ctl<0) { fprintf(log,"error=control_open errno=%d\n",errno); return 15; }
    FILE *in=fdopen(ctl,"r"); if (!in) return 16;
    char *line=NULL; size_t cap=0;
    int stage=0;
    while (getline(&line,&cap,in)>0) {
        if (!strncmp(line,"FIRST",5) && stage==0) {
            uint64_t t=now_ns();
            int rc=drmModeSetCrtc(fd,crtc,a.fb,0,0,&c->connector_id,1,mode);
            fprintf(log,"first_modeset_start_ns=%"PRIu64" first_modeset_end_ns=%"PRIu64" first_modeset_ret=%d errno=%d\n",
                    t,now_ns(),rc,rc?errno:0); fflush(log);
            if (rc) { marker(dir,"first.failed","first_modeset_failed\n"); return 17; }
            log_crtc(fd,crtc,"first",log); fflush(log);
            sleep(6); marker(dir,"first.done","first_modeset_done\n"); stage=1;
        } else if (!strncmp(line,"FLIP",4) && stage==1) {
            flipped=0;
            uint64_t t=now_ns();
            int rc=drmModePageFlip(fd,crtc,b.fb,DRM_MODE_PAGE_FLIP_EVENT,NULL);
            fprintf(log,"flip_start_ns=%"PRIu64" flip_ioctl_end_ns=%"PRIu64" flip_ioctl_ret=%d errno=%d\n",
                    t,now_ns(),rc,rc?errno:0); fflush(log);
            if (rc) { marker(dir,"flip.failed","page_flip_failed\n"); return 18; }
            drmEventContext ev={.version=DRM_EVENT_CONTEXT_VERSION,.page_flip_handler=event_flip};
            for (int i=0;i<50 && !flipped;i++) {
                fd_set fds; FD_ZERO(&fds); FD_SET(fd,&fds);
                struct timeval tv={.tv_sec=0,.tv_usec=100000};
                if (select(fd+1,&fds,NULL,NULL,&tv)>0) drmHandleEvent(fd,&ev);
            }
            fprintf(log,"flip_event=%d flip_end_ns=%"PRIu64"\n",flipped,now_ns()); fflush(log);
            if (!flipped) { marker(dir,"flip.failed","page_flip_event_timeout\n"); return 19; }
            log_crtc(fd,crtc,"flip",log); fflush(log);
            sleep(6); marker(dir,"flip.done","flip_done\n"); stage=2;
        } else if (!strncmp(line,"QUIT",4)) break;
        else { fprintf(log,"error=bad_control stage=%d command=%s",stage,line); fflush(log); return 20; }
    }
    fprintf(log,"status=%s end_monotonic_ns=%"PRIu64" visible_pixels=UNOBSERVED\n",stage==2?"DRM_SEQUENCE_PASS":"INCOMPLETE",now_ns());
    fflush(log); marker(dir,"finished",stage==2?"DRM_SEQUENCE_PASS\n":"INCOMPLETE\n");
    free(line);
    // Keep the second pattern on screen through the worker's final readback.
    sleep(1);
    return stage==2?0:21;
}
