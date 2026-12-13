/* arka-paste: paste what was just picked in the clipboard history (Meta + V), as Windows does.
 *
 * KDE's history only puts the picked item on the clipboard. Its popup starts this program
 * (see patch-popup.sh), which waits until the item really is on the clipboard and then presses
 * Shift + Insert in the window that has the keyboard again. Shift + Insert and not Ctrl + V,
 * because terminals take it too.
 *
 * KWin gives both protocols used here only to programs that ask for them in a desktop file
 * (org.arka.paste.desktop). The program takes no input, reads no clipboard content, and can
 * press nothing but those two keys. */
#include "ext-data-control-client.h"
#include "fake-input-client.h"
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

enum { LEFT_SHIFT = 42, INSERT = 110 };      /* linux/input-event-codes.h */
enum { WAIT_MS = 600, SETTLE_MS = 80 };      /* for the new item; for the popup to give the keyboard back */

static struct org_kde_kwin_fake_input *input;
static struct ext_data_control_manager_v1 *control;
static struct wl_seat *seat;
static int selections;

static void offer(void *d, struct ext_data_control_device_v1 *c, struct ext_data_control_offer_v1 *o) { (void)d; (void)c; (void)o; }
static void selection(void *d, struct ext_data_control_device_v1 *c, struct ext_data_control_offer_v1 *o) {
    (void)d; (void)c;
    if (o) { ext_data_control_offer_v1_destroy(o); selections++; }
}
static void primary(void *d, struct ext_data_control_device_v1 *c, struct ext_data_control_offer_v1 *o) {
    (void)d; (void)c;
    if (o) ext_data_control_offer_v1_destroy(o);
}
static void finished(void *d, struct ext_data_control_device_v1 *c) { (void)d; (void)c; }
static const struct ext_data_control_device_v1_listener device_events = { offer, selection, finished, primary };

static void global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t version) {
    (void)d;
    if (!strcmp(iface, org_kde_kwin_fake_input_interface.name) && version >= 4)
        input = wl_registry_bind(r, name, &org_kde_kwin_fake_input_interface, 4);
    else if (!strcmp(iface, ext_data_control_manager_v1_interface.name))
        control = wl_registry_bind(r, name, &ext_data_control_manager_v1_interface, 1);
    else if (!strcmp(iface, wl_seat_interface.name) && !seat)
        seat = wl_registry_bind(r, name, &wl_seat_interface, 1);
}
static void gone(void *d, struct wl_registry *r, uint32_t name) { (void)d; (void)r; (void)name; }
static const struct wl_registry_listener registry_events = { global, gone };

static long now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000L + t.tv_nsec / 1000000;
}

/* Handles events until `done` selections were seen or `ms` passed. */
static void wait_events(struct wl_display *display, int done, long ms) {
    long end = now_ms() + ms;
    while (selections < done) {
        long left = end - now_ms();
        struct pollfd p = { wl_display_get_fd(display), POLLIN, 0 };
        if (left <= 0) return;
        while (wl_display_prepare_read(display) != 0) wl_display_dispatch_pending(display);
        wl_display_flush(display);
        if (poll(&p, 1, (int)left) > 0) wl_display_read_events(display);
        else wl_display_cancel_read(display);
        if (wl_display_dispatch_pending(display) < 0) return;
    }
}

static void key(struct wl_display *display, uint32_t code, uint32_t state) {
    org_kde_kwin_fake_input_keyboard_key(input, code, state);
    wl_display_roundtrip(display);
}

int main(void) {
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) { fputs("arka-paste: no Wayland display\n", stderr); return 1; }
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_events, NULL);
    wl_display_roundtrip(display);
    if (!input) { fputs("arka-paste: the desktop does not let this program press keys\n", stderr); return 1; }
    if (control && seat) {
        /* The first selection is what is on the clipboard now, the second the picked item. If the
         * item was there before this program started, there is no second one and the wait ends. */
        struct ext_data_control_device_v1 *device = ext_data_control_manager_v1_get_data_device(control, seat);
        ext_data_control_device_v1_add_listener(device, &device_events, NULL);
        wait_events(display, 2, WAIT_MS);
    }
    wait_events(display, selections + 1, SETTLE_MS);
    org_kde_kwin_fake_input_authenticate(input, "ArkaOS", "Paste the item picked in the clipboard history");
    key(display, LEFT_SHIFT, 1);
    key(display, INSERT, 1);
    key(display, INSERT, 0);
    key(display, LEFT_SHIFT, 0);
    wl_display_disconnect(display);
    return 0;
}
