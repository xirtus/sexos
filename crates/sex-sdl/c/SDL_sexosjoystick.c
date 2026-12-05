/* SPDX-License-Identifier: GPL-3.0-only */
/* SDL2 joysticks for SexOS: the game controllers Shell tells the focused window about
 * (sex_app::pad, through sex_sdl_pad_take). SexUSB has already decoded every
 * controller into SDL's standard layout, so each one is a game controller at once:
 * its mapping is the identity (button n is SDL_GameControllerButton n, axes are
 * left X/Y, right X/Y, then the triggers), and its USB ids give SDL its real type
 * (Xbox 360, Xbox One, PS4, PS5) for button labels.
 *
 * It takes the slot of SDL's dummy joystick driver (SDL_JOYSTICK_DUMMY), so SDL's
 * own joystick sources stay as they are. */
#include "SDL_internal.h"

#include "SDL_events.h"
#include "SDL_joystick.h"
#include "joystick/SDL_sysjoystick.h"
#include "joystick/SDL_joystick_c.h"

#include "sexos_shim.h"

#define PADS 8

typedef struct
{
    SDL_bool present;
    SDL_JoystickID id;
    int kind;
    Uint16 vendor, product;
    SDL_bool bluetooth;
    SDL_Joystick *open;
    /* The newest state, for a joystick opened after it arrived. */
    Uint32 buttons;
    Sint16 axes[6];
    int battery;
} Pad;

static Pad pads[PADS];

static const char *kind_name(int kind)
{
    switch (kind) {
    case 1: return "Xbox 360 Controller";
    case 2: return "Xbox Controller";
    case 3: return "DualSense Wireless Controller";
    case 4: return "DualShock 4 Wireless Controller";
    default: return "Gamepad";
    }
}

/* The pad at SDL's device index: the present ones, in number order. */
static Pad *pad_at(int device_index)
{
    int i;
    for (i = 0; i < PADS; ++i) {
        if (pads[i].present && device_index-- == 0) {
            return &pads[i];
        }
    }
    return NULL;
}

/* Joystick axis values: sticks as they come, triggers spread over the full axis
 * (SDL's game controller layer maps -32768..32767 to a trigger's 0..32767). */
static Sint16 joystick_axis(int axis, Sint16 v)
{
    if (axis >= 4) {
        int t = (int)v * 2 - 32768;
        return (Sint16)SDL_clamp(t, -32768, 32767);
    }
    return v;
}

static SDL_JoystickPowerLevel power_level(int battery)
{
    int percent = battery & 0x7F;
    if (battery == 0x7F) {
        return SDL_JOYSTICK_POWER_UNKNOWN;
    }
    if (battery & 0x80) {
        return SDL_JOYSTICK_POWER_WIRED;
    }
    if (percent <= 5) {
        return SDL_JOYSTICK_POWER_EMPTY;
    }
    if (percent <= 20) {
        return SDL_JOYSTICK_POWER_LOW;
    }
    if (percent <= 70) {
        return SDL_JOYSTICK_POWER_MEDIUM;
    }
    return SDL_JOYSTICK_POWER_FULL;
}

/* Hand an open joystick the pad's state: SDL itself only sends what changed. */
static void deliver(Pad *p)
{
    int i;
    if (!p->open) {
        return;
    }
    for (i = 0; i < 6; ++i) {
        SDL_PrivateJoystickAxis(p->open, (Uint8)i, joystick_axis(i, p->axes[i]));
    }
    for (i = 0; i < 21; ++i) {
        SDL_PrivateJoystickButton(p->open, (Uint8)i, (p->buttons >> i) & 1 ? SDL_PRESSED : SDL_RELEASED);
    }
    SDL_PrivateJoystickBatteryLevel(p->open, power_level(p->battery));
}

static int SEXOS_JoystickInit(void)
{
    SDL_zeroa(pads);
    return 0;
}

static int SEXOS_JoystickGetCount(void)
{
    int i, n = 0;
    for (i = 0; i < PADS; ++i) {
        n += pads[i].present ? 1 : 0;
    }
    return n;
}

/* Every event waiting, in order, so a press and release between two frames both
 * reach the game. */
static void SEXOS_JoystickDetect(void)
{
    struct sex_sdl_pad e;
    while (sex_sdl_pad_take(&e)) {
        Pad *p;
        if (e.pad < 0 || e.pad >= PADS) {
            continue;
        }
        p = &pads[e.pad];
        switch (e.op) {
        case SEX_SDL_PAD_CONNECTED:
            if (p->present) {
                SDL_PrivateJoystickRemoved(p->id);
            }
            SDL_zerop(p);
            p->present = SDL_TRUE;
            p->id = SDL_GetNextJoystickInstanceID();
            p->kind = e.kind;
            p->vendor = (Uint16)e.vendor;
            p->product = (Uint16)e.product;
            p->bluetooth = e.bluetooth ? SDL_TRUE : SDL_FALSE;
            p->battery = 0x7F;
            SDL_PrivateJoystickAdded(p->id);
            break;
        case SEX_SDL_PAD_STATE:
            if (!p->present) {
                break;
            }
            p->buttons = e.buttons;
            SDL_memcpy(p->axes, e.axes, sizeof(p->axes));
            p->battery = e.battery;
            deliver(p);
            break;
        case SEX_SDL_PAD_GONE:
            if (p->present) {
                p->present = SDL_FALSE;
                p->open = NULL;
                SDL_PrivateJoystickRemoved(p->id);
            }
            break;
        default:
            break;
        }
    }
}

static const char *SEXOS_JoystickGetDeviceName(int device_index)
{
    Pad *p = pad_at(device_index);
    return p ? kind_name(p->kind) : NULL;
}

static const char *SEXOS_JoystickGetDevicePath(int device_index)
{
    (void)device_index;
    return NULL;
}

static int SEXOS_JoystickGetDeviceSteamVirtualGamepadSlot(int device_index)
{
    (void)device_index;
    return -1;
}

static int SEXOS_JoystickGetDevicePlayerIndex(int device_index)
{
    Pad *p = pad_at(device_index);
    return p ? (int)(p - pads) : -1;
}

static void SEXOS_JoystickSetDevicePlayerIndex(int device_index, int player_index)
{
    (void)device_index;
    (void)player_index;
}

static SDL_JoystickGUID SEXOS_JoystickGetDeviceGUID(int device_index)
{
    Pad *p = pad_at(device_index);
    SDL_JoystickGUID guid;
    if (!p) {
        SDL_zero(guid);
        return guid;
    }
    /* 's' marks these as SexOS's own: no mapping database entry for another
     * system's driver matches them, so the identity mapping below is used. */
    return SDL_CreateJoystickGUID(p->bluetooth ? SDL_HARDWARE_BUS_BLUETOOTH : SDL_HARDWARE_BUS_USB,
                                  p->vendor, p->product, 0, NULL, kind_name(p->kind), 's', 0);
}

static SDL_JoystickID SEXOS_JoystickGetDeviceInstanceID(int device_index)
{
    Pad *p = pad_at(device_index);
    return p ? p->id : -1;
}

static int SEXOS_JoystickOpen(SDL_Joystick *joystick, int device_index)
{
    Pad *p = pad_at(device_index);
    if (!p) {
        return SDL_SetError("No such controller");
    }
    joystick->hwdata = (struct joystick_hwdata *)p;
    joystick->naxes = 6;
    joystick->nbuttons = 21;
    joystick->nhats = 0;
    joystick->epowerlevel = power_level(p->battery);
    p->open = joystick;
    deliver(p);
    return 0;
}

/* Rumble and the light bar go to the Shell, which passes them on only while this
   program has focus. SDL itself sends zero when a timed rumble ends. */
static int SEXOS_JoystickRumble(SDL_Joystick *joystick, Uint16 low, Uint16 high)
{
    Pad *p = (Pad *)joystick->hwdata;
    if (!p || !p->present) {
        return SDL_SetError("Controller gone");
    }
    return sex_sdl_pad_rumble((int32_t)(p - pads), low, high) ? 0 : SDL_SetError("Rumble not delivered");
}

static int SEXOS_JoystickRumbleTriggers(SDL_Joystick *joystick, Uint16 left, Uint16 right)
{
    (void)joystick;
    (void)left;
    (void)right;
    return SDL_Unsupported();
}

static Uint32 SEXOS_JoystickGetCapabilities(SDL_Joystick *joystick)
{
    Pad *p = (Pad *)joystick->hwdata;
    if (!p) {
        return 0;
    }
    switch (p->kind) {
    case 1: case 2: return SDL_JOYCAP_RUMBLE;
    case 3: case 4: return SDL_JOYCAP_RUMBLE | SDL_JOYCAP_LED;
    default: return 0; /* other HID gamepads: no output yet */
    }
}

static int SEXOS_JoystickSetLED(SDL_Joystick *joystick, Uint8 red, Uint8 green, Uint8 blue)
{
    Pad *p = (Pad *)joystick->hwdata;
    if (!p || !p->present) {
        return SDL_SetError("Controller gone");
    }
    if (p->kind != 3 && p->kind != 4) {
        return SDL_Unsupported();
    }
    return sex_sdl_pad_light((int32_t)(p - pads), red, green, blue) ? 0 : SDL_SetError("Light not delivered");
}

static int SEXOS_JoystickSendEffect(SDL_Joystick *joystick, const void *data, int size)
{
    (void)joystick;
    (void)data;
    (void)size;
    return SDL_Unsupported();
}

static int SEXOS_JoystickSetSensorsEnabled(SDL_Joystick *joystick, SDL_bool enabled)
{
    (void)joystick;
    (void)enabled;
    return SDL_Unsupported();
}

static void SEXOS_JoystickUpdate(SDL_Joystick *joystick)
{
    /* Detect delivers every state as it arrives. */
    (void)joystick;
}

static void SEXOS_JoystickClose(SDL_Joystick *joystick)
{
    Pad *p = (Pad *)joystick->hwdata;
    if (p && p->open == joystick) {
        p->open = NULL;
    }
    joystick->hwdata = NULL;
}

static void SEXOS_JoystickQuit(void)
{
    SDL_zeroa(pads);
}

static SDL_bool SEXOS_JoystickGetGamepadMapping(int device_index, SDL_GamepadMapping *out)
{
    SDL_InputMapping *buttons[21];
    int i;
    if (!pad_at(device_index)) {
        return SDL_FALSE;
    }
    buttons[0] = &out->a; buttons[1] = &out->b; buttons[2] = &out->x; buttons[3] = &out->y;
    buttons[4] = &out->back; buttons[5] = &out->guide; buttons[6] = &out->start;
    buttons[7] = &out->leftstick; buttons[8] = &out->rightstick;
    buttons[9] = &out->leftshoulder; buttons[10] = &out->rightshoulder;
    buttons[11] = &out->dpup; buttons[12] = &out->dpdown; buttons[13] = &out->dpleft; buttons[14] = &out->dpright;
    buttons[15] = &out->misc1;
    buttons[16] = &out->paddle1; buttons[17] = &out->paddle2; buttons[18] = &out->paddle3; buttons[19] = &out->paddle4;
    buttons[20] = &out->touchpad;
    for (i = 0; i < 21; ++i) {
        buttons[i]->kind = EMappingKind_Button;
        buttons[i]->target = (Uint8)i;
    }
    out->leftx.kind = EMappingKind_Axis; out->leftx.target = 0;
    out->lefty.kind = EMappingKind_Axis; out->lefty.target = 1;
    out->rightx.kind = EMappingKind_Axis; out->rightx.target = 2;
    out->righty.kind = EMappingKind_Axis; out->righty.target = 3;
    out->lefttrigger.kind = EMappingKind_Axis; out->lefttrigger.target = 4;
    out->righttrigger.kind = EMappingKind_Axis; out->righttrigger.target = 5;
    return SDL_TRUE;
}

SDL_JoystickDriver SDL_DUMMY_JoystickDriver = {
    SEXOS_JoystickInit,
    SEXOS_JoystickGetCount,
    SEXOS_JoystickDetect,
    SEXOS_JoystickGetDeviceName,
    SEXOS_JoystickGetDevicePath,
    SEXOS_JoystickGetDeviceSteamVirtualGamepadSlot,
    SEXOS_JoystickGetDevicePlayerIndex,
    SEXOS_JoystickSetDevicePlayerIndex,
    SEXOS_JoystickGetDeviceGUID,
    SEXOS_JoystickGetDeviceInstanceID,
    SEXOS_JoystickOpen,
    SEXOS_JoystickRumble,
    SEXOS_JoystickRumbleTriggers,
    SEXOS_JoystickGetCapabilities,
    SEXOS_JoystickSetLED,
    SEXOS_JoystickSendEffect,
    SEXOS_JoystickSetSensorsEnabled,
    SEXOS_JoystickUpdate,
    SEXOS_JoystickClose,
    SEXOS_JoystickQuit,
    SEXOS_JoystickGetGamepadMapping
};
