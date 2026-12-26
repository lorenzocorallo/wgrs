/* sway offers xdg_wm_base 5, aquamarine insists on 6; wlroots knows 6. Only for the outer sway of the test. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdint.h>
struct wl_display; struct wlr_xdg_shell;
struct wlr_xdg_shell *wlr_xdg_shell_create(struct wl_display *d, uint32_t v) {
	struct wlr_xdg_shell *(*next)(struct wl_display *, uint32_t) = dlsym(RTLD_NEXT, "wlr_xdg_shell_create");
	(void)v; return next(d, 6);
}
