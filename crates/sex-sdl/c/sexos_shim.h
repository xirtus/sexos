/* SPDX-License-Identifier: GPL-3.0-only */
/* The Rust side of SDL's SexOS backends (crates/sex-sdl/src/lib.rs): the program's
 * window, its keys and pointer, and its sound ring, as sex-app gives them. */
#ifndef SEXOS_SHIM_H
#define SEXOS_SHIM_H
#include <stdint.h>

enum {
    SEX_SDL_NONE = 0,
    SEX_SDL_KEY = 1,     /* code (set-1 or Linux-normalised), shift, control, text */
    SEX_SDL_POINTER = 2, /* x, y, buttons, kind (1 move 2 down 3 up 4 wheel 5 leave), detail */
    SEX_SDL_CLOSE = 3,
    SEX_SDL_RESIZE = 4,  /* x = width, y = height */
    SEX_SDL_KEYUP = 5,   /* code: the key a press delivered went up */
};

struct sex_sdl_event {
    int32_t kind;
    int32_t code;
    int32_t shift;
    int32_t control;
    int32_t text;        /* the character the key types, or 0 */
    int32_t x, y;
    int32_t buttons;
    int32_t pointer;
    int32_t detail;
};

/* The window: opened on the first call, then the same one. Returns its pixel area
 * (0x00RRGGBB, row-major at the width shown) and its length in pixels. */
uint32_t *sex_sdl_window_pixels(uint64_t *len);
void sex_sdl_window_size(int32_t *w, int32_t *h);
void sex_sdl_window_present(int32_t w, int32_t h);
void sex_sdl_window_title(const char *title);
/* 1 and the event, or 0 when nothing is waiting. */
int32_t sex_sdl_poll(struct sex_sdl_event *out);

/* Game controllers (sex_app::pad), in SDL's standard layout. */
enum { SEX_SDL_PAD_CONNECTED = 1, SEX_SDL_PAD_STATE = 2, SEX_SDL_PAD_GONE = 3 };
struct sex_sdl_pad {
    int32_t op;
    int32_t pad;         /* 0..7, for as long as the controller stays */
    int32_t kind;        /* 1 Xbox 360, 2 Xbox One/Series, 3 DualSense, 4 DualShock 4, 5 other */
    int32_t vendor, product, bluetooth;
    uint32_t buttons;    /* bit n: SDL_GameControllerButton n */
    int16_t axes[6];     /* LX LY RX RY (-32768..32767, Y down), LT RT (0..32767) */
    int32_t battery;     /* percent | 0x80 charging, or 0x7F: none reported */
};
/* 1 and the oldest controller event, or 0 when none waits. */
/* Full screen on (1) or off (0); 1 when the Shell took the request. */
int32_t sex_sdl_window_fullscreen(int32_t on);
/* The window's Shell surface id (VK_SEXOS_surface). */
uint64_t sex_sdl_window_surface(void);
int32_t sex_sdl_pad_take(struct sex_sdl_pad *out);
/* Rumble (0..65535 each motor) or light controller `pad`; 1 when sent, 0 when not. */
int32_t sex_sdl_pad_rumble(int32_t pad, uint16_t low, uint16_t high);
int32_t sex_sdl_pad_light(int32_t pad, uint8_t red, uint8_t green, uint8_t blue);

/* Sound: stereo i16 frames at `rate` into the program's sound ring. */
int32_t sex_sdl_audio_open(uint32_t rate);
uint64_t sex_sdl_audio_write(const int16_t *frames, uint64_t count);
uint64_t sex_sdl_audio_room(void);
uint64_t sex_sdl_audio_pending(void);
void sex_sdl_audio_close(void);

/* A line in the serial record. */
void sex_sdl_record(const char *line);
#endif
