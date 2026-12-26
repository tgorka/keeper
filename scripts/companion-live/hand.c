/* The person's pointer and keyboard on the live trial's own compositor
 * (`wayland.py`). It stays for the whole scenario, as a device does, and reads
 * one act a line from standard input:
 *
 *   m <x> <y>          move to a pixel of the screen
 *   b <1|3> <1|0>      a button, left or right, down or up
 *   w <steps>          turn the wheel, down for more than none
 *   k <code> <1|0>     a key of the kernel's number, down or up
 *   l <layout>         another keyboard layout
 *
 *   hand <screen width> <screen height>
 *
 * The two protocols are wlroots' virtual pointer and the virtual keyboard; only
 * the requests used here are spelled out, so nothing has to be generated. */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>

#define COUNT(list) (int)(sizeof(list) / sizeof(*(list)))

static const struct wl_interface *plain[5];

static const struct wl_message pointer_requests[] = {
    {"motion", "uff", plain},    {"motion_absolute", "uuuuu", plain}, {"button", "uuu", plain},
    {"axis", "uuf", plain},      {"frame", "", plain},                {"axis_source", "u", plain},
    {"axis_stop", "uu", plain},  {"axis_discrete", "uufi", plain},
};
static const struct wl_interface pointer_interface = {
    "zwlr_virtual_pointer_v1", 1, COUNT(pointer_requests), pointer_requests, 0, NULL};
static const struct wl_interface *pointer_made[] = {&wl_seat_interface, &pointer_interface};
static const struct wl_message pointers_requests[] = {{"create_virtual_pointer", "?on", pointer_made}};
static const struct wl_interface pointers_interface = {
    "zwlr_virtual_pointer_manager_v1", 1, COUNT(pointers_requests), pointers_requests, 0, NULL};
enum { MOTION_ABSOLUTE = 1, BUTTON = 2, FRAME = 4, AXIS_SOURCE = 5, AXIS_DISCRETE = 7 };

static const struct wl_message keyboard_requests[] = {
    {"keymap", "uhu", plain}, {"key", "uuu", plain}, {"modifiers", "uuuu", plain}};
static const struct wl_interface keyboard_interface = {
    "zwp_virtual_keyboard_v1", 1, COUNT(keyboard_requests), keyboard_requests, 0, NULL};
static const struct wl_interface *keyboard_made[] = {&wl_seat_interface, &keyboard_interface};
static const struct wl_message keyboards_requests[] = {{"create_virtual_keyboard", "on", keyboard_made}};
static const struct wl_interface keyboards_interface = {
    "zwp_virtual_keyboard_manager_v1", 1, COUNT(keyboards_requests), keyboards_requests, 0, NULL};
enum { KEYMAP = 0, KEY = 1, MODIFIERS = 2 };

static struct wl_proxy *pointers, *keyboards;
static struct wl_seat *seat;

static void offered(void *data, struct wl_registry *registry, uint32_t name, const char *what, uint32_t version) {
  (void)data, (void)version;
  if (!strcmp(what, pointers_interface.name)) pointers = wl_registry_bind(registry, name, &pointers_interface, 1);
  if (!strcmp(what, keyboards_interface.name)) keyboards = wl_registry_bind(registry, name, &keyboards_interface, 1);
  if (!strcmp(what, wl_seat_interface.name)) seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
}
static void gone(void *data, struct wl_registry *registry, uint32_t name) { (void)data, (void)registry, (void)name; }
static const struct wl_registry_listener listener = {offered, gone};

static uint32_t now(void) {
  struct timespec at;
  clock_gettime(CLOCK_MONOTONIC, &at);
  return (uint32_t)(at.tv_sec * 1000 + at.tv_nsec / 1000000);
}

static struct xkb_state *laid_out(struct wl_proxy *keyboard, const char *layout) {
  static struct xkb_context *context;
  if (!context) context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
  struct xkb_rule_names names = {.rules = "evdev", .model = "pc105", .layout = layout};
  struct xkb_keymap *map = context ? xkb_keymap_new_from_names(context, &names, XKB_KEYMAP_COMPILE_NO_FLAGS) : NULL;
  char *text = map ? xkb_keymap_get_as_string(map, XKB_KEYMAP_FORMAT_TEXT_V1) : NULL;
  int file = memfd_create("keymap", MFD_CLOEXEC);
  if (!text || file < 0) return NULL;
  size_t size = strlen(text) + 1;
  if (write(file, text, size) != (ssize_t)size) return NULL;
  wl_proxy_marshal(keyboard, KEYMAP, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, file, (uint32_t)size);
  struct xkb_state *state = xkb_state_new(map);
  free(text);
  close(file);
  return state;
}

int main(int count, char **words) {
  if (count != 3) return 2;
  uint32_t width = (uint32_t)atoi(words[1]), height = (uint32_t)atoi(words[2]);
  struct wl_display *display = wl_display_connect(NULL);
  if (!display) return fputs("no compositor\n", stderr), 1;
  struct wl_registry *registry = wl_display_get_registry(display);
  wl_registry_add_listener(registry, &listener, NULL);
  wl_display_roundtrip(display);
  if (!pointers || !keyboards || !seat) return fputs("no virtual pointer or keyboard\n", stderr), 1;
  struct wl_proxy *pointer = wl_proxy_marshal_constructor(pointers, 0, &pointer_interface, seat, NULL);
  struct wl_proxy *keyboard = wl_proxy_marshal_constructor(keyboards, 0, &keyboard_interface, seat, NULL);
  struct xkb_state *state = laid_out(keyboard, "us");
  if (!state || wl_display_roundtrip(display) < 0) return fputs("no keyboard\n", stderr), 1;
  puts("ready");
  fflush(stdout);

  char line[64], layout[32];
  unsigned a, b;
  int steps;
  while (fgets(line, sizeof line, stdin)) {
    if (sscanf(line, "m %u %u", &a, &b) == 2) {
      wl_proxy_marshal(pointer, MOTION_ABSOLUTE, now(), a, b, width, height);
      wl_proxy_marshal(pointer, FRAME);
    } else if (sscanf(line, "b %u %u", &a, &b) == 2) {
      wl_proxy_marshal(pointer, BUTTON, now(), a == 3 ? 0x111 : 0x110, b);
      wl_proxy_marshal(pointer, FRAME);
    } else if (sscanf(line, "w %d", &steps) == 1) {
      wl_proxy_marshal(pointer, AXIS_SOURCE, WL_POINTER_AXIS_SOURCE_WHEEL);
      wl_proxy_marshal(pointer, AXIS_DISCRETE, now(), WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_int(15 * steps),
                       steps);
      wl_proxy_marshal(pointer, FRAME);
    } else if (sscanf(line, "k %u %u", &a, &b) == 2) {
      wl_proxy_marshal(keyboard, KEY, now(), a, b);
      xkb_state_update_key(state, a + 8, b ? XKB_KEY_DOWN : XKB_KEY_UP);
      wl_proxy_marshal(keyboard, MODIFIERS, xkb_state_serialize_mods(state, XKB_STATE_MODS_DEPRESSED),
                       xkb_state_serialize_mods(state, XKB_STATE_MODS_LATCHED),
                       xkb_state_serialize_mods(state, XKB_STATE_MODS_LOCKED),
                       xkb_state_serialize_layout(state, XKB_STATE_LAYOUT_EFFECTIVE));
    } else if (sscanf(line, "l %31s", layout) == 1) {
      state = laid_out(keyboard, layout);
      if (!state) return fputs("no such layout\n", stderr), 1;
    }
    if (wl_display_roundtrip(display) < 0) return fputs("the compositor went\n", stderr), 1;
  }
  return 0;
}
