/* Native host of Lyra. One implementation per system: host_mac.m, host_linux.c, host_win.cpp.
 *
 * The host owns windows, WebViews, tray, menus, shortcuts and the keychain. It holds no
 * application logic: everything it learns goes to Blood as an event, and Blood answers with calls.
 *
 * Threads: call every function on the main thread, except lyra_host_wake.
 * Strings: UTF-8, pointer and length, not NUL-terminated.
 */
#ifndef LYRA_HOST_H
#define LYRA_HOST_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define LYRA_OK 0
#define LYRA_SECOND_INSTANCE 1 /* init only: the arguments went to the running Lyra, exit now */
#define LYRA_FAILED (-1)
#define LYRA_UNSUPPORTED (-2)

/* `data_dir` is the settings folder. `args` are the command line arguments, separated by '\n'.
 * Creates that folder, starts the app object, and takes the single-instance lock. */
int32_t lyra_host_init(const uint8_t *data_dir, size_t data_dir_len, const uint8_t *args, size_t args_len);

/* Runs the event loop until an event is queued or `timeout_ms` passes (UINT32_MAX: no limit),
 * sleeping in between. Returns the byte length of the oldest event, or 0. When it is longer than
 * `cap`, nothing is copied and the event stays queued, so the caller can grow its buffer. */
uint64_t lyra_host_pump(uint32_t timeout_ms, uint8_t *out, size_t cap);

/* Makes lyra_host_pump return early. Safe on every thread. */
void lyra_host_wake(void);

/* Runs one operation. `target` is a window label or another name, `payload` its data. */
int32_t lyra_host_call(const uint8_t *op, size_t op_len, const uint8_t *target, size_t target_len,
                       const uint8_t *payload, size_t payload_len);

/* Reads one value. Returns its byte length, 0 when empty or unknown, and copies only when it fits. */
uint64_t lyra_host_query(const uint8_t *name, size_t name_len, const uint8_t *target, size_t target_len,
                         uint8_t *out, size_t cap);

/* EVENTS: "type\tlabel\tdetail\nbody". Text in the first line never holds '\t' or '\n'.
 *
 * message  label  page URL   body: what the main frame posted, as is. Messages of iframes are dropped.
 * load     label  started|finished|failed   body: URL
 * moved    label             position or size changed, sent for every change
 * close    label             the user wants to close. The window stays open until "close" is called.
 * external label             body: URL of a new window or a refused main-frame page. Nothing was opened.
 * menu     id                a menu or tray item. Clicking the tray icon sends the id "tray".
 * shortcut id                a registered global shortcut was pressed
 * link                       body: a lyra:// or ytmd:// URL. The host sends one for every such argument of
 *                            init and of a second launch, and for links the system delivers
 * launch                     body: arguments of a second launch, separated by '\n'. Only shows the window
 * theme           light|dark
 * file     id                body: path picked by "pick"
 * quit                       the system or the user wants Lyra to end
 *
 * CALLS: op, target, payload. Payload lines are "key=value\n". Numbers are decimal logical pixels.
 *
 * asset     path   bytes of a local page, served at lyra://app/<path> with the strict CSP of the ui pages
 * script    label  document-start script of the next window with that label, main frame only
 * frames    label  allowed pages, one rule per line, checked for every frame before a page loads.
 *                  Replaces the earlier list. Without a list nothing but lyra://app/ loads.
 * main_frames label  same syntax. The main frame needs a match here and in `frames`. Unset: `frames` only.
 *                  May change at any time, such as during a sign-in. A refused main-frame page sends "external".
 *
 *   Rule: "about:blank" and "about:srcdoc" match exactly. Others are scheme://host/path. Parse the URL,
 *   never compare it as text: the scheme and host are equal without regard to case, "*." before the host
 *   also covers the host itself and its subdomains (a.google.com, not evilgoogle.com), and the URL has no
 *   user, no password and no port. A path that ends in "/" is a prefix, any other path is exact. The query
 *   and fragment are ignored. A URL that cannot be parsed is refused.
 *
 * open      label  url= title= width= height= min_width= min_height= x= y= (optional) maximized=0|1
 *                  visible=0|1 minimized=0|1 decorations=0|1 on_top=0|1 resizable=0|1 devtools=0|1
 *                  user_agent= (optional)
 * show hide focus minimize unminimize close reload back forward   label
 * drag      label  moves the window with the pointer while the left button is down
 * title     label  text
 * zoom      label  factor, such as 1.25
 * bounds    label  x y width height, separated by spaces. "center width height" centres.
 * navigate  label  URL
 * eval      label  JavaScript for the main frame
 * free      label  drops cached earlier pages where the WebView keeps them
 * progress  label  "none", "normal 42" or "paused 42" on the dock or taskbar
 * tray      -      "style=0|1|2\n" then one "id\ttext\tenabled" line per item, "-" is a separator
 *                  The glyph comes from tray_icon.h: black for style 2, white for style 1, style 0 follows
 *                  the theme (black on light). macOS tints it itself. Every call applies the style again
 * appmenu   -      macOS only: "menu\ttitle", then "id\ttext\tshortcut" lines. Standard items: "role\tname"
 * shortcut  id     Electron accelerator, such as "CommandOrControl+Shift+K". LYRA_FAILED when refused
 * shortcut_clear   removes every global shortcut
 * autostart -      "1" or "0"
 * notify    -      title, newline, body. Silent
 * browser   -      https URL for the default browser
 * pick      id     file extension to choose, such as "css". Answers with a "file" event
 * secret    name   stores the payload in the keychain. An empty payload deletes it
 * restart   -      starts a new process and quits
 * attention label
 * exit      -      ends the event loop for good
 *
 * QUERIES: name, target
 *
 * url label | bounds label ("x y width height") | flags label (words of: visible minimized maximized fullscreen)
 * screens (one "x y width height" work area per line, the first is the primary) | theme | secret name | webview (version)
 * autostart ("1" or "0")
 * exe (absolute path of the running program, symlinks resolved. ui/ and inject/ are found from it)
 */
#ifdef __cplusplus
}
#endif
#endif
