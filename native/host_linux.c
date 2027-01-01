/* GTK and WebKitGTK 4.1 native host. All callbacks dispatch on the default main context. */
#include "host.h"
#include "tray_icon.h"
#include <gtk/gtk.h>
#include <gdk/gdkx.h>
#include <webkit2/webkit2.h>
#include <libsoup/soup.h>
#include <libayatana-appindicator/app-indicator.h>
#include <libsecret/secret.h>
#include <X11/keysym.h>
#include <glib/gstdio.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#define APP "dev.aphelion.lyra"
#define CSP "default-src 'self'; img-src 'self' https: data:; style-src 'self'; script-src 'self'; connect-src ipc: http://ipc.localhost"
#define WORLD "dev.aphelion.lyra.bridge"
#define MESSAGE_LIMIT (1024 * 1024)

typedef struct {
    char *label;
    GtkWidget *window;
    WebKitWebView *view;
    gboolean load_failed;
} LyraWindow;

typedef struct { char *id; unsigned mods; KeyCode key; } Hotkey;
static GApplication *app;
static WebKitWebContext *context;
static GHashTable *windows, *assets, *scripts, *rules, *main_rules;
static GQueue events = G_QUEUE_INIT;
static gint awakened;
static gboolean exiting;
static AppIndicator *tray;
static char *tray_dir;
static GPtrArray *hotkeys;
static unsigned numlock;
static const SecretSchema secrets = {
    .name = APP, .flags = SECRET_SCHEMA_NONE,
    .attributes = {{"name", SECRET_SCHEMA_ATTRIBUTE_STRING}, {NULL, 0}}
};

static const char *text(const char *s) { return s ? s : ""; }

static void event(const char *kind, const char *label, const char *detail, const char *body) {
    g_autofree char *safe = g_strdup(text(detail));
    g_strdelimit(safe, "\r\n\t", ' ');
    g_queue_push_tail(&events, g_strdup_printf("%s\t%s\t%s\n%s", kind, text(label), safe, text(body)));
}

static gboolean is_link(const char *uri) {
    return g_ascii_strncasecmp(uri, "lyra://", 7) == 0 || g_ascii_strncasecmp(uri, "ytmd://", 7) == 0;
}

static gboolean about(const char *uri) {
    return !strcmp(uri, "about:blank") || !strcmp(uri, "about:srcdoc");
}
static GUri *parse_page(const char *uri) {
    if (!uri || strpbrk(uri, "\r\n\t \\")) return NULL;
    GUri *u = g_uri_parse(uri, G_URI_FLAGS_ENCODED, NULL);
    if (u && (!*text(g_uri_get_host(u)) || g_uri_get_userinfo(u) || g_uri_get_port(u) != -1))
        g_clear_pointer(&u, g_uri_unref);
    return u;
}
static gboolean matches(gchar **frames, const char *uri) {
    if (!uri) return FALSE;
    g_autoptr(GUri) u = parse_page(uri);
    if (!frames) return u && !g_ascii_strcasecmp(g_uri_get_scheme(u), "lyra") && !g_ascii_strcasecmp(g_uri_get_host(u), "app");
    for (gchar **f = frames; *f; ++f) {
        if (about(*f)) { if (!strcmp(uri, *f)) return TRUE; continue; }
        g_autoptr(GUri) r = parse_page(*f);
        if (!u || !r || g_ascii_strcasecmp(g_uri_get_scheme(u), g_uri_get_scheme(r))) continue;
        const char *host = g_uri_get_host(u), *domain = g_uri_get_host(r);
        if (g_str_has_prefix(domain, "*.")) {
            size_t hn = strlen(host), dn = strlen(domain + 2);
            if (g_ascii_strcasecmp(host, domain + 2) &&
                !(hn > dn + 1 && host[hn - dn - 1] == '.' && !g_ascii_strcasecmp(host + hn - dn, domain + 2))) continue;
        } else if (g_ascii_strcasecmp(host, domain)) continue;
        const char *path = g_uri_get_path(u), *rule = g_uri_get_path(r);
        if (!*path) path = "/";
        if (!*rule) rule = "/";
        if (g_str_has_suffix(rule, "/") ? g_str_has_prefix(path, rule) : !strcmp(path, rule)) return TRUE;
    }
    return FALSE;
}
static gboolean allowed(const char *label, const char *uri, gboolean main) {
    gchar **extra = main ? g_hash_table_lookup(main_rules, label) : NULL;
    return matches(g_hash_table_lookup(rules, label), uri) && (!extra || matches(extra, uri));
}
static gboolean valid_rule(const char *line) {
    if (about(line)) return TRUE;
    g_autoptr(GUri) u = parse_page(line);
    if (!u) return FALSE;
    const char *host = g_uri_get_host(u);
    if (g_str_has_prefix(host, "*.")) host += 2;
    return *host && !strchr(host, '*');
}

static const char *asset_type(const char *path) {
    if (g_str_has_suffix(path, ".html")) return "text/html; charset=utf-8";
    if (g_str_has_suffix(path, ".css")) return "text/css; charset=utf-8";
    if (g_str_has_suffix(path, ".js")) return "text/javascript; charset=utf-8";
    if (g_str_has_suffix(path, ".png")) return "image/png";
    if (g_str_has_suffix(path, ".svg")) return "image/svg+xml";
    return "application/octet-stream";
}

static void asset_request(WebKitURISchemeRequest *request, gpointer unused) {
    (void)unused;
    const char *uri = webkit_uri_scheme_request_get_uri(request);
    g_autoptr(GUri) u = g_uri_parse(uri, G_URI_FLAGS_ENCODED, NULL);
    const char *path = u ? g_uri_get_path(u) : "";
    const char *method = webkit_uri_scheme_request_get_http_method(request);
    GBytes *bytes = u && !strcmp(text(g_uri_get_host(u)), "app") && !g_uri_get_userinfo(u) &&
        g_uri_get_port(u) == -1 && !strcmp(text(method), "GET") && *path == '/'
        ? g_hash_table_lookup(assets, path + 1) : NULL;
    g_autoptr(GBytes) empty = bytes ? NULL : g_bytes_new_static("", 0);
    g_autoptr(GInputStream) stream = g_memory_input_stream_new_from_bytes(bytes ? bytes : empty);
    g_autoptr(WebKitURISchemeResponse) response = webkit_uri_scheme_response_new(stream, bytes ? g_bytes_get_size(bytes) : 0);
    SoupMessageHeaders *headers = soup_message_headers_new(SOUP_MESSAGE_HEADERS_RESPONSE);
    soup_message_headers_append(headers, "Content-Security-Policy", CSP);
    soup_message_headers_append(headers, "X-Content-Type-Options", "nosniff");
    webkit_uri_scheme_response_set_http_headers(response, headers); /* takes ownership */
    webkit_uri_scheme_response_set_content_type(response, asset_type(path));
    webkit_uri_scheme_response_set_status(response, bytes ? 200 : 404, NULL);
    webkit_uri_scheme_request_finish_with_response(request, response);
}

static void post_message(WebKitUserContentManager *manager, WebKitJavascriptResult *result, LyraWindow *w) {
    (void)manager;
    JSCValue *value = webkit_javascript_result_get_js_value(result);
    if (!jsc_value_is_string(value)) return;
    g_autoptr(GBytes) body = jsc_value_to_string_as_bytes(value);
    gsize len;
    const char *data = g_bytes_get_data(body, &len);
    if (!len || len > MESSAGE_LIMIT || memchr(data, 0, len)) return;
    const char *uri = webkit_web_view_get_uri(w->view);
    if (!allowed(w->label, uri, TRUE)) return;
    g_autofree char *message = g_strndup(data, len);
    event("message", w->label, uri, message);
}

static gboolean policy(WebKitWebView *view, WebKitPolicyDecision *decision, WebKitPolicyDecisionType type, LyraWindow *w) {
    (void)view;
    if (type == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
        WebKitResponsePolicyDecision *r = WEBKIT_RESPONSE_POLICY_DECISION(decision);
        const char *uri = webkit_uri_request_get_uri(webkit_response_policy_decision_get_request(r));
        gboolean main = webkit_response_policy_decision_is_main_frame_main_resource(r);
        if (main && !allowed(w->label, uri, TRUE)) {
            event("external", w->label, "", uri);
            webkit_policy_decision_ignore(decision);
            return TRUE;
        }
        if (!webkit_response_policy_decision_is_mime_type_supported(r)) {
            webkit_policy_decision_ignore(decision);
            return TRUE;
        }
        return FALSE;
    }
    WebKitNavigationAction *action = webkit_navigation_policy_decision_get_navigation_action(WEBKIT_NAVIGATION_POLICY_DECISION(decision));
    const char *uri = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
    if (type == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION && allowed(w->label, uri, FALSE)) return FALSE;
    webkit_policy_decision_ignore(decision);
    /* WebKitGTK 4.1 does not identify the target frame in this policy signal.
     * Never surface an unattributed subframe refusal as an external main navigation. */
    if (type == WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION) event("external", w->label, "", uri);
    return TRUE;
}

static gboolean permission(WebKitWebView *view, WebKitPermissionRequest *request, gpointer unused) {
    (void)view; (void)unused;
    webkit_permission_request_deny(request);
    return TRUE;
}
static void download(WebKitWebContext *ctx, WebKitDownload *d, gpointer unused) {
    (void)ctx; (void)unused;
    webkit_download_cancel(d);
}
static gboolean load_error(WebKitWebView *view, WebKitLoadEvent phase, const gchar *uri, GError *e, LyraWindow *w) {
    (void)view; (void)phase;
    w->load_failed = TRUE;
    if (!g_error_matches(e, WEBKIT_NETWORK_ERROR, WEBKIT_NETWORK_ERROR_CANCELLED) &&
        !g_error_matches(e, WEBKIT_POLICY_ERROR, WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE))
        event("load", w->label, "failed", uri);
    return TRUE;
}
static void load_changed(WebKitWebView *view, WebKitLoadEvent phase, LyraWindow *w) {
    if (phase == WEBKIT_LOAD_STARTED) {
        w->load_failed = FALSE;
        event("load", w->label, "started", webkit_web_view_get_uri(view));
    } else if (phase == WEBKIT_LOAD_FINISHED && !w->load_failed) {
        event("load", w->label, "finished", webkit_web_view_get_uri(view));
    }
}
static gboolean window_close(GtkWidget *widget, GdkEvent *e, LyraWindow *w) {
    (void)widget; (void)e;
    event("close", w->label, "", "");
    return TRUE;
}
static gboolean window_moved(GtkWidget *widget, GdkEvent *e, LyraWindow *w) {
    (void)widget; (void)e;
    event("moved", w->label, "", "");
    return FALSE;
}
static void window_free(LyraWindow *w) {
    gtk_widget_destroy(w->window);
    g_free(w->label);
    g_free(w);
}

static const char *field(gchar **opts, const char *key, const char *fallback) {
    size_t n = strlen(key);
    for (; *opts; ++opts)
        if (!strncmp(*opts, key, n) && (*opts)[n] == '=') return *opts + n + 1;
    return fallback;
}
static int number(gchar **opts, const char *key, int fallback, int min, int max) {
    const char *s = field(opts, key, NULL);
    if (!s) return fallback;
    gint64 value;
    return g_ascii_string_to_signed(s, 10, min, max, &value, NULL) ? (int)value : fallback;
}

static void user_script(WebKitUserContentManager *m, const char *code, const char *world) {
    WebKitUserScript *script = world ? webkit_user_script_new_for_world(code, WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
        WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, world, NULL, NULL) : webkit_user_script_new(code,
        WEBKIT_USER_CONTENT_INJECT_TOP_FRAME, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, NULL, NULL);
    webkit_user_content_manager_add_script(m, script);
    webkit_user_script_unref(script);
}

static int open_window(const char *label, const char *payload) {
    if (!*label || strpbrk(label, "\r\n\t") || g_hash_table_contains(windows, label)) return LYRA_FAILED;
    g_auto(GStrv) opts = g_strsplit(payload, "\n", -1);
    const char *uri = field(opts, "url", "");
    if (!allowed(label, uri, TRUE)) return LYRA_FAILED;
    LyraWindow *w = g_new0(LyraWindow, 1);
    w->label = g_strdup(label);
    w->window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    g_autoptr(WebKitUserContentManager) m = webkit_user_content_manager_new();
    /* Unlike the default world's handler, this native handler is not visible to pages
     * or frames. Only the isolated top-frame script owns the forwarding listener. */
    g_signal_connect(m, "script-message-received::lyra", G_CALLBACK(post_message), w);
    if (!webkit_user_content_manager_register_script_message_handler_in_world(m, "lyra", WORLD)) {
        window_free(w);
        return LYRA_FAILED;
    }
    user_script(m, "document.addEventListener('__lyra_message',e=>{if(e.target===document && typeof e.detail==='string')"
        " window.webkit.messageHandlers.lyra.postMessage(e.detail)},true);", WORLD);
    user_script(m, "(()=>{const send=window.chrome; if(send?.webview)return;"
        "const postMessage=s=>{if(typeof s==='string')document.dispatchEvent(new CustomEvent('__lyra_message',{detail:s}))};"
        "Object.defineProperty(window,'chrome',{value:Object.freeze({webview:Object.freeze({postMessage})})});})();", NULL);
    const char *script = g_hash_table_lookup(scripts, label);
    if (script && *script) user_script(m, script, NULL);
    w->view = g_object_new(WEBKIT_TYPE_WEB_VIEW, "web-context", context, "user-content-manager", m, NULL);
    WebKitSettings *settings = webkit_web_view_get_settings(w->view);
    webkit_settings_set_enable_developer_extras(settings, number(opts, "devtools", 0, 0, 1));
    webkit_settings_set_enable_media_stream(settings, FALSE);
    webkit_settings_set_javascript_can_open_windows_automatically(settings, TRUE); /* policy denies the popup */
    const char *ua = field(opts, "user_agent", "");
    if (*ua) webkit_settings_set_user_agent(settings, ua);
    g_signal_connect(w->view, "decide-policy", G_CALLBACK(policy), w);
    g_signal_connect(w->view, "permission-request", G_CALLBACK(permission), w);
    g_signal_connect(w->view, "load-changed", G_CALLBACK(load_changed), w);
    g_signal_connect(w->view, "load-failed", G_CALLBACK(load_error), w);
    g_signal_connect(w->window, "delete-event", G_CALLBACK(window_close), w);
    g_signal_connect(w->window, "configure-event", G_CALLBACK(window_moved), w);
    g_signal_connect(w->window, "window-state-event", G_CALLBACK(window_moved), w);
    gtk_window_set_title(GTK_WINDOW(w->window), field(opts, "title", "Lyra"));
    gtk_window_set_default_icon_name(APP);
    gtk_window_set_default_size(GTK_WINDOW(w->window), number(opts, "width", 1024, 1, 8192), number(opts, "height", 720, 1, 8192));
    GdkGeometry min = {.min_width = number(opts, "min_width", 1, 1, 8192), .min_height = number(opts, "min_height", 1, 1, 8192)};
    gtk_window_set_geometry_hints(GTK_WINDOW(w->window), NULL, &min, GDK_HINT_MIN_SIZE);
    if (field(opts, "x", NULL) && field(opts, "y", NULL))
        gtk_window_move(GTK_WINDOW(w->window), number(opts, "x", 0, -32768, 32767), number(opts, "y", 0, -32768, 32767));
    gtk_window_set_resizable(GTK_WINDOW(w->window), number(opts, "resizable", 1, 0, 1));
    gtk_window_set_decorated(GTK_WINDOW(w->window), number(opts, "decorations", 1, 0, 1));
    gtk_window_set_keep_above(GTK_WINDOW(w->window), number(opts, "on_top", 0, 0, 1));
    gtk_container_add(GTK_CONTAINER(w->window), GTK_WIDGET(w->view));
    gtk_widget_show(GTK_WIDGET(w->view));
    g_hash_table_insert(windows, g_strdup(label), w);
    g_hash_table_remove(scripts, label);
    if (number(opts, "maximized", 0, 0, 1)) gtk_window_maximize(GTK_WINDOW(w->window));
    if (number(opts, "minimized", 0, 0, 1)) gtk_window_iconify(GTK_WINDOW(w->window));
    if (number(opts, "visible", 1, 0, 1)) gtk_widget_show(w->window);
    webkit_web_view_load_uri(w->view, uri);
    return LYRA_OK;
}

static void args_links(const char *args, gboolean first) {
    g_auto(GStrv) lines = g_strsplit(args, "\n", -1);
    if (first && g_strv_contains((const gchar *const *)lines, "--lyra-native-restart")) return;
    for (char **s = lines; *s; ++s)
        if (is_link(*s)) event("link", "", "", *s);
}
static void remote_launch(GApplication *a, const char *name, GVariant *args, gpointer unused) {
    (void)a; (void)name; (void)unused;
    gsize len;
    const char *bytes = g_variant_get_fixed_array(args, &len, 1);
    if (len > MESSAGE_LIMIT || (len && (memchr(bytes, 0, len) || !g_utf8_validate(bytes, len, NULL)))) return;
    g_autofree char *value = g_strndup(len ? bytes : "", len);
    event("launch", "", "", value);
    args_links(value, FALSE);
}
static const char *theme(void) {
    gboolean dark = FALSE;
    gchar *name = NULL;
    g_object_get(gtk_settings_get_default(), "gtk-application-prefer-dark-theme", &dark, "gtk-theme-name", &name, NULL);
    g_autofree char *lower = g_ascii_strdown(text(name), -1);
    g_free(name);
    return dark || strstr(lower, "dark") ? "dark" : "light";
}
static void theme_changed(GObject *object, GParamSpec *p, gpointer unused) {
    (void)object; (void)p; (void)unused;
    event("theme", "", theme(), "");
}
static GdkFilterReturn key_event(GdkXEvent *native, GdkEvent *e, gpointer unused) {
    (void)e; (void)unused;
    XEvent *x = native;
    if (x->type == KeyPress) for (guint i = 0; i < hotkeys->len; ++i) {
        Hotkey *key = g_ptr_array_index(hotkeys, i);
        if (x->xkey.keycode == key->key && (x->xkey.state & ~(LockMask | numlock)) == key->mods) {
            event("shortcut", key->id, "", "");
            return GDK_FILTER_REMOVE;
        }
    }
    return GDK_FILTER_CONTINUE;
}
static void key_free(Hotkey *k) { g_free(k->id); g_free(k); }
static unsigned numlock_mask(Display *d) {
    unsigned mask = 0;
    XModifierKeymap *m = XGetModifierMapping(d);
    if (!m) return 0;
    KeyCode c = XKeysymToKeycode(d, XK_Num_Lock);
    for (int i = 0; c && i < 8 * m->max_keypermod; ++i)
        if (m->modifiermap[i] == c) mask |= 1u << (i / m->max_keypermod);
    XFreeModifiermap(m);
    return mask;
}
static int shortcut(const char *id, const char *payload, gboolean clear) {
    GdkDisplay *display = gdk_display_get_default();
    if (!GDK_IS_X11_DISPLAY(display)) return LYRA_UNSUPPORTED;
    Display *d = gdk_x11_display_get_xdisplay(display);
    XID root = DefaultRootWindow(d);
    unsigned locks[] = {0, LockMask, numlock, LockMask | numlock};
    if (clear) {
        XUngrabKey(d, AnyKey, AnyModifier, root);
        XFlush(d);
        g_ptr_array_set_size(hotkeys, 0);
        return LYRA_OK;
    }
    if (!*id || strpbrk(id, "\r\n\t")) return LYRA_FAILED;
    g_auto(GStrv) tokens = g_strsplit(payload, "+", -1);
    unsigned mods = 0;
    KeySym key = NoSymbol;
    for (char **s = tokens; *s; ++s) {
        g_autofree char *part = g_ascii_strdown(*s, -1);
        unsigned flag = 0;
        if (!strcmp(part, "commandorcontrol") || !strcmp(part, "cmdorctrl") || !strcmp(part, "ctrl") ||
            !strcmp(part, "control")) flag = ControlMask;
        else if (!strcmp(part, "alt") || !strcmp(part, "option")) flag = Mod1Mask;
        else if (!strcmp(part, "shift")) flag = ShiftMask;
        else if (!strcmp(part, "super") || !strcmp(part, "meta") || !strcmp(part, "command") || !strcmp(part, "cmd")) flag = Mod4Mask;
        else if (key == NoSymbol && !s[1]) {
            const char *alias = !strcmp(part, "mediaplaypause") ? "XF86AudioPlay" :
                !strcmp(part, "medianexttrack") ? "XF86AudioNext" : !strcmp(part, "mediaprevioustrack") ? "XF86AudioPrev" :
                !strcmp(part, "mediastop") ? "XF86AudioStop" : !strcmp(part, "space") ? "space" :
                !strcmp(part, "up") ? "Up" : !strcmp(part, "down") ? "Down" : !strcmp(part, "left") ? "Left" :
                !strcmp(part, "right") ? "Right" : !strcmp(part, "enter") ? "Return" : *s;
            key = XStringToKeysym(alias);
        } else return LYRA_FAILED;
        if (flag && mods & flag) return LYRA_FAILED;
        mods |= flag;
    }
    KeyCode code = key == NoSymbol ? 0 : XKeysymToKeycode(d, key);
    if (!code) return LYRA_FAILED;
    for (guint i = 0; i < hotkeys->len; ++i) {
        Hotkey *k = g_ptr_array_index(hotkeys, i);
        if (!strcmp(id, k->id) || (k->key == code && k->mods == mods)) return LYRA_FAILED;
    }
    gdk_x11_display_error_trap_push(display);
    for (guint i = 0; i < G_N_ELEMENTS(locks); ++i) XGrabKey(d, code, mods | locks[i], root, False, GrabModeAsync, GrabModeAsync);
    if (gdk_x11_display_error_trap_pop(display)) {
        for (guint i = 0; i < G_N_ELEMENTS(locks); ++i) XUngrabKey(d, code, mods | locks[i], root);
        return LYRA_FAILED;
    }
    Hotkey *k = g_new(Hotkey, 1);
    *k = (Hotkey){g_strdup(id), mods, code};
    g_ptr_array_add(hotkeys, k);
    return LYRA_OK;
}

int32_t lyra_host_init(const uint8_t *dir, size_t dn, const uint8_t *args, size_t an) {
    if (!dn || an > MESSAGE_LIMIT) return LYRA_FAILED;
    g_autofree char *data = g_strndup((const char *)dir, dn);
    app = g_application_new(APP, G_APPLICATION_DEFAULT_FLAGS);
    GSimpleAction *action = g_simple_action_new("launch", G_VARIANT_TYPE("ay"));
    g_signal_connect(action, "activate", G_CALLBACK(remote_launch), NULL);
    g_action_map_add_action(G_ACTION_MAP(app), G_ACTION(action));
    g_object_unref(action);
    if (!g_application_register(app, NULL, NULL) || !g_application_get_dbus_connection(app)) return LYRA_FAILED;
    if (g_application_get_is_remote(app)) {
        g_action_group_activate_action(G_ACTION_GROUP(app), "launch", g_variant_new_fixed_array(G_VARIANT_TYPE_BYTE, args, an, 1));
        if (!g_dbus_connection_flush_sync(g_application_get_dbus_connection(app), NULL, NULL)) return LYRA_FAILED;
        return LYRA_SECOND_INSTANCE;
    }
    if (!gtk_init_check(NULL, NULL)) return LYRA_UNSUPPORTED;
    g_autofree char *profile = g_build_filename(data, "webkit", NULL);
    g_autofree char *cache = g_build_filename(profile, "cache", NULL);
    if (g_mkdir_with_parents(profile, 0700) != 0) return LYRA_FAILED;
    g_autoptr(WebKitWebsiteDataManager) manager = webkit_website_data_manager_new("base-data-directory", profile, "base-cache-directory", cache, NULL);
    context = webkit_web_context_new_with_website_data_manager(manager);
    g_autofree char *cookies = g_build_filename(profile, "cookies.sqlite", NULL);
    webkit_cookie_manager_set_persistent_storage(webkit_web_context_get_cookie_manager(context), cookies, WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE);
    webkit_web_context_register_uri_scheme(context, "lyra", asset_request, NULL, NULL);
    WebKitSecurityManager *security = webkit_web_context_get_security_manager(context);
    webkit_security_manager_register_uri_scheme_as_secure(security, "lyra");
    webkit_security_manager_register_uri_scheme_as_cors_enabled(security, "lyra");
    g_signal_connect(context, "download-started", G_CALLBACK(download), NULL);
    windows = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, (GDestroyNotify)window_free);
    assets = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, (GDestroyNotify)g_bytes_unref);
    scripts = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, g_free);
    rules = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, (GDestroyNotify)g_strfreev);
    main_rules = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, (GDestroyNotify)g_strfreev);
    hotkeys = g_ptr_array_new_with_free_func((GDestroyNotify)key_free);
    GdkDisplay *display = gdk_display_get_default();
    if (GDK_IS_X11_DISPLAY(display)) {
        numlock = numlock_mask(gdk_x11_display_get_xdisplay(display));
        gdk_window_add_filter(NULL, key_event, NULL);
    }
    GtkSettings *settings = gtk_settings_get_default();
    g_signal_connect(settings, "notify::gtk-theme-name", G_CALLBACK(theme_changed), NULL);
    g_signal_connect(settings, "notify::gtk-application-prefer-dark-theme", G_CALLBACK(theme_changed), NULL);
    if (an && !memchr(args, 0, an) && g_utf8_validate((const char *)args, an, NULL)) {
        g_autofree char *value = g_strndup((const char *)args, an);
        args_links(value, TRUE);
    }
    return LYRA_OK;
}

static gboolean timeout_expired(gpointer expired) { *(gboolean *)expired = TRUE; return G_SOURCE_REMOVE; }
static gint wake_pending;
static gboolean wake_dispatch(gpointer unused) {
    (void)unused;
    g_atomic_int_set(&wake_pending, 0);
    g_atomic_int_set(&awakened, 1);
    return G_SOURCE_REMOVE;
}
void lyra_host_wake(void) {
    if (g_atomic_int_compare_and_exchange(&wake_pending, 0, 1))
        g_idle_add_full(G_PRIORITY_DEFAULT, wake_dispatch, NULL, NULL);
}
uint64_t lyra_host_pump(uint32_t ms, uint8_t *out, size_t cap) {
    gboolean expired = FALSE;
    GSource *timer = ms > 0 && ms != UINT32_MAX ? g_timeout_source_new(ms) : NULL;
    if (timer) {
        g_source_set_callback(timer, timeout_expired, &expired, NULL);
        g_source_attach(timer, NULL);
    }
    while (!exiting && g_queue_is_empty(&events) && !expired && !g_atomic_int_compare_and_exchange(&awakened, TRUE, FALSE))
        if (!g_main_context_iteration(NULL, ms != 0) || ms == 0) {
            if (ms == 0) break;
        }
    if (timer) { g_source_destroy(timer); g_source_unref(timer); }
    const char *first = g_queue_peek_head(&events);
    if (exiting || !first) return 0;
    size_t len = strlen(first);
    if (len <= cap) { memcpy(out, first, len); g_free(g_queue_pop_head(&events)); }
    return len;
}

static void menu_click(GtkMenuItem *item, gpointer id) { (void)item; event("menu", id, "", ""); }
static int set_tray(const char *value) {
    g_auto(GStrv) lines = g_strsplit(value, "\n", -1);
    gint64 style;
    if (!lines[0] || !g_str_has_prefix(lines[0], "style=") ||
        !g_ascii_string_to_signed(lines[0] + 6, 10, 0, 2, &style, NULL)) return LYRA_FAILED;
    if (!tray_dir) tray_dir = g_dir_make_tmp("lyra-tray-XXXXXX", NULL);
    if (!tray_dir) return LYRA_FAILED;
    gboolean white = style == 1 || (style == 0 && !strcmp(theme(), "dark"));
    const char *glyph = white ? "lyra-tray-white" : "lyra-tray-black";
    g_autofree char *filename = g_strdup_printf("%s/%s.png", tray_dir, glyph);
    if (!g_file_test(filename, G_FILE_TEST_EXISTS)) {
        uint8_t pixels[LYRA_TRAY_SIZE * LYRA_TRAY_SIZE * 4];
        lyra_tray_pixels(white ? 255 : 0, pixels);
        g_autoptr(GdkPixbuf) image = gdk_pixbuf_new_from_data(pixels, GDK_COLORSPACE_RGB, TRUE, 8,
            LYRA_TRAY_SIZE, LYRA_TRAY_SIZE, LYRA_TRAY_SIZE * 4, NULL, NULL);
        if (!gdk_pixbuf_save(image, filename, "png", NULL, NULL)) return LYRA_FAILED;
    }
    GtkWidget *menu = gtk_menu_new();
    for (char **line = lines + 1; *line; ++line) {
        if (!**line) continue;
        GtkWidget *item;
        if (!strcmp(*line, "-")) item = gtk_separator_menu_item_new();
        else {
            g_auto(GStrv) parts = g_strsplit(*line, "\t", 3);
            if (g_strv_length(parts) != 3 || strpbrk(parts[0], "\r\n\t")) continue;
            item = gtk_menu_item_new_with_label(parts[1]);
            gtk_widget_set_sensitive(item, !strcmp(parts[2], "1"));
            g_object_set_data_full(G_OBJECT(item), "lyra-id", g_strdup(parts[0]), g_free);
            g_signal_connect(item, "activate", G_CALLBACK(menu_click), g_object_get_data(G_OBJECT(item), "lyra-id"));
        }
        gtk_menu_shell_append(GTK_MENU_SHELL(menu), item);
    }
    gtk_widget_show_all(menu);
    if (!tray) tray = app_indicator_new_with_path(APP, glyph, APP_INDICATOR_CATEGORY_APPLICATION_STATUS, tray_dir);
    app_indicator_set_icon_full(tray, glyph, "Lyra");
    app_indicator_set_menu(tray, GTK_MENU(menu));
    app_indicator_set_status(tray, APP_INDICATOR_STATUS_ACTIVE);
    return LYRA_OK;
}
static gchar *autostart_path(void) { return g_build_filename(g_get_user_config_dir(), "autostart", APP ".desktop", NULL); }
static gchar *exe_path(void) { return g_file_read_link("/proc/self/exe", NULL); }
static int set_autostart(const char *value) {
    g_autofree char *path = autostart_path();
    if (!strcmp(value, "0")) return !g_file_test(path, G_FILE_TEST_EXISTS) || !g_unlink(path) ? LYRA_OK : LYRA_FAILED;
    if (strcmp(value, "1")) return LYRA_FAILED;
    g_autofree char *exe = exe_path();
    if (!exe || strpbrk(exe, "\n\r")) return LYRA_FAILED;
    g_autoptr(GString) command = g_string_new("\"");
    for (const char *p = exe; *p; ++p) {
        if (strchr("\"`$\\", *p)) g_string_append_c(command, '\\');
        if (*p == '%') g_string_append_c(command, '%');
        g_string_append_c(command, *p);
    }
    g_string_append_c(command, '"');
    g_autoptr(GKeyFile) file = g_key_file_new();
    g_key_file_set_string(file, "Desktop Entry", "Type", "Application");
    g_key_file_set_string(file, "Desktop Entry", "Name", "Lyra");
    g_key_file_set_string(file, "Desktop Entry", "Exec", command->str);
    g_autofree char *parent = g_path_get_dirname(path);
    return !g_mkdir_with_parents(parent, 0700) && g_key_file_save_to_file(file, path, NULL) ? LYRA_OK : LYRA_FAILED;
}
static void picked(GtkDialog *dialog, int response, gpointer id) {
    g_autofree char *path = response == GTK_RESPONSE_ACCEPT ? gtk_file_chooser_get_filename(GTK_FILE_CHOOSER(dialog)) : NULL;
    event("file", id, "", path);
    gtk_widget_destroy(GTK_WIDGET(dialog));
}
static int pick(const char *id, const char *extension) {
    if (!*id || strpbrk(id, "\r\n\t")) return LYRA_FAILED;
    GtkWidget *dialog = gtk_file_chooser_dialog_new("Choose a file", NULL, GTK_FILE_CHOOSER_ACTION_OPEN,
        "Cancel", GTK_RESPONSE_CANCEL, "Open", GTK_RESPONSE_ACCEPT, NULL);
    GtkFileFilter *filter = gtk_file_filter_new();
    g_autofree char *pattern = g_strconcat("*.", extension, NULL);
    gtk_file_filter_add_pattern(filter, pattern);
    gtk_file_chooser_add_filter(GTK_FILE_CHOOSER(dialog), filter);
    g_object_set_data_full(G_OBJECT(dialog), "lyra-id", g_strdup(id), g_free);
    g_signal_connect(dialog, "response", G_CALLBACK(picked), g_object_get_data(G_OBJECT(dialog), "lyra-id"));
    gtk_widget_show(dialog);
    return LYRA_OK;
}

int32_t lyra_host_call(const uint8_t *op, size_t on, const uint8_t *target, size_t tn, const uint8_t *payload, size_t pn) {
    if (!windows || exiting) return LYRA_FAILED;
    if ((on && memchr(op, 0, on)) || (tn && memchr(target, 0, tn))) return LYRA_FAILED;
    g_autofree char *name = g_strndup(on ? (const char *)op : "", on);
    g_autofree char *id = g_strndup(tn ? (const char *)target : "", tn);
#define OP(s) (!strcmp(name, s))
    if (OP("asset")) {
        if (!*id || *id == '/' || strpbrk(id, "?#\\")) return LYRA_FAILED;
        g_hash_table_replace(assets, g_strdup(id), g_bytes_new(payload, pn));
        return LYRA_OK;
    }
    if (pn && (memchr(payload, 0, pn) || !g_utf8_validate((const char *)payload, pn, NULL))) return LYRA_FAILED;
    g_autofree char *value = g_strndup(pn ? (const char *)payload : "", pn);
    if (OP("frames") || OP("main_frames")) {
        if (!*id || strpbrk(id, "\r\n\t")) return LYRA_FAILED;
        g_auto(GStrv) list = g_strsplit(value, "\n", -1);
        for (char **line = list; *line; ++line) if (**line && !valid_rule(*line)) return LYRA_FAILED;
        g_hash_table_replace(OP("frames") ? rules : main_rules, g_strdup(id), g_steal_pointer(&list));
    } else if (OP("script")) {
        if (g_hash_table_contains(windows, id)) return LYRA_FAILED;
        g_hash_table_replace(scripts, g_strdup(id), g_strdup(value));
    } else if (OP("open")) return open_window(id, value);
    else if (OP("exit")) {
        exiting = TRUE;
        g_hash_table_remove_all(windows);
        if (tray) app_indicator_set_status(tray, APP_INDICATOR_STATUS_PASSIVE);
        if (tray_dir) {
            g_autofree char *white = g_build_filename(tray_dir, "lyra-tray-white.png", NULL);
            g_autofree char *black = g_build_filename(tray_dir, "lyra-tray-black.png", NULL);
            g_unlink(white); g_unlink(black); g_rmdir(tray_dir);
        }
    }
    else if (OP("tray")) return set_tray(value);
    else if (OP("shortcut") || OP("shortcut_clear")) return shortcut(id, value, OP("shortcut_clear"));
    else if (OP("appmenu") || OP("progress")) return LYRA_UNSUPPORTED;
    else if (OP("autostart")) return set_autostart(value);
    else if (OP("pick")) return pick(id, value);
    else if (OP("secret")) {
        g_autoptr(GError) error = NULL;
        if (pn) secret_password_store_sync(&secrets, SECRET_COLLECTION_DEFAULT, "Lyra", value, NULL, &error, "name", id, NULL);
        else secret_password_clear_sync(&secrets, NULL, &error, "name", id, NULL);
        if (pn) explicit_bzero(value, pn);
        return error ? LYRA_FAILED : LYRA_OK;
    } else if (OP("notify")) {
        g_autoptr(GDBusProxy) proxy = g_dbus_proxy_new_sync(g_application_get_dbus_connection(app),
            G_DBUS_PROXY_FLAGS_DO_NOT_LOAD_PROPERTIES | G_DBUS_PROXY_FLAGS_DO_NOT_CONNECT_SIGNALS,
            NULL, "org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications", NULL, NULL);
        if (!proxy) return LYRA_UNSUPPORTED;
        GVariantBuilder hints;
        g_variant_builder_init(&hints, G_VARIANT_TYPE_VARDICT);
        g_variant_builder_add(&hints, "{sv}", "suppress-sound", g_variant_new_boolean(TRUE));
        char *body = strchr(value, '\n');
        if (body) *body++ = 0;
        g_autofree char *plain = g_markup_escape_text(text(body), -1);
        g_autoptr(GVariant) answer = g_dbus_proxy_call_sync(proxy, "Notify",
            g_variant_new("(susss@as@a{sv}i)", "Lyra", 0u, APP, value, plain, g_variant_new_strv(NULL, 0), g_variant_builder_end(&hints), -1),
            G_DBUS_CALL_FLAGS_NONE, 3000, NULL, NULL);
        return answer ? LYRA_OK : LYRA_UNSUPPORTED;
    } else if (OP("browser")) {
        g_autoptr(GUri) uri = g_uri_parse(value, G_URI_FLAGS_NONE, NULL);
        if (!uri || g_ascii_strcasecmp(g_uri_get_scheme(uri), "https") || !g_uri_get_host(uri) || g_uri_get_userinfo(uri)) return LYRA_FAILED;
        return g_app_info_launch_default_for_uri(value, NULL, NULL) ? LYRA_OK : LYRA_FAILED;
    } else if (OP("restart")) {
        g_autofree char *exe = exe_path();
        GDBusConnection *bus = g_application_get_dbus_connection(app);
        g_dbus_connection_set_exit_on_close(bus, FALSE);
        if (!g_dbus_connection_close_sync(bus, NULL, NULL)) return LYRA_FAILED;
        if (!exe || !g_spawn_async(NULL, (char *[]){exe, "--lyra-native-restart", NULL}, NULL, G_SPAWN_DEFAULT, NULL, NULL, NULL, NULL)) return LYRA_FAILED;
        event("quit", "", "", "");
    } else {
        LyraWindow *w = g_hash_table_lookup(windows, id);
        if (!w) return LYRA_FAILED;
        GtkWindow *win = GTK_WINDOW(w->window);
        if (OP("show")) gtk_widget_show(w->window);
        else if (OP("hide")) gtk_widget_hide(w->window);
        else if (OP("focus")) gtk_window_present(win);
        else if (OP("minimize")) gtk_window_iconify(win);
        else if (OP("drag")) {
            GdkWindow *surface = gtk_widget_get_window(w->window);
            if (!surface) return LYRA_FAILED;
            GdkDevice *pointer = gdk_seat_get_pointer(gdk_display_get_default_seat(gdk_window_get_display(surface)));
            int x, y;
            GdkModifierType pressed;
            gdk_window_get_device_position(surface, pointer, NULL, NULL, &pressed);
            gdk_device_get_position(pointer, NULL, &x, &y);
            if (pressed & GDK_BUTTON1_MASK) gtk_window_begin_move_drag(win, 1, x, y, GDK_CURRENT_TIME);
        }
        else if (OP("unminimize")) gtk_window_deiconify(win);
        else if (OP("close")) g_hash_table_remove(windows, id);
        else if (OP("reload")) webkit_web_view_reload(w->view);
        else if (OP("back")) webkit_web_view_go_back(w->view);
        else if (OP("forward")) webkit_web_view_go_forward(w->view);
        else if (OP("title")) gtk_window_set_title(win, value);
        else if (OP("attention")) gtk_window_set_urgency_hint(win, TRUE);
        else if (OP("free")) return LYRA_UNSUPPORTED;
        else if (OP("navigate")) {
            if (!allowed(id, value, TRUE)) { event("external", id, "", value); return LYRA_FAILED; }
            webkit_web_view_load_uri(w->view, value);
        } else if (OP("eval")) webkit_web_view_evaluate_javascript(w->view, value, pn, NULL, NULL, NULL, NULL, NULL);
        else if (OP("zoom")) {
            char *end;
            double n = g_ascii_strtod(value, &end);
            if (*end || !isfinite(n) || n < 0.25 || n > 5) return LYRA_FAILED;
            webkit_web_view_set_zoom_level(w->view, n);
        } else if (OP("bounds")) {
            int x, y, width, height;
            char extra;
            gboolean center = sscanf(value, "center %d %d %c", &width, &height, &extra) == 2;
            if ((!center && sscanf(value, "%d %d %d %d %c", &x, &y, &width, &height, &extra) != 4) ||
                width < 1 || height < 1 || width > 8192 || height > 8192) return LYRA_FAILED;
            if (center) gtk_window_set_position(win, GTK_WIN_POS_CENTER);
            else if (GDK_IS_X11_DISPLAY(gdk_display_get_default())) gtk_window_move(win, x, y);
            gtk_window_resize(win, width, height);
            if (!GDK_IS_X11_DISPLAY(gdk_display_get_default())) return LYRA_UNSUPPORTED;
        } else return LYRA_UNSUPPORTED;
    }
#undef OP
    return LYRA_OK;
}

uint64_t lyra_host_query(const uint8_t *name, size_t nn, const uint8_t *target, size_t tn, uint8_t *out, size_t cap) {
    if (!windows || exiting) return 0;
    g_autofree char *key = g_strndup(nn ? (const char *)name : "", nn);
    g_autofree char *id = g_strndup(tn ? (const char *)target : "", tn);
    g_autoptr(GString) result = g_string_new(NULL);
    if (!strcmp(key, "theme")) g_string_append(result, theme());
    else if (!strcmp(key, "exe")) {
        g_autofree char *path = exe_path();
        g_string_append(result, text(path));
    }
    else if (!strcmp(key, "webview")) g_string_printf(result, "%u.%u.%u", webkit_get_major_version(), webkit_get_minor_version(), webkit_get_micro_version());
    else if (!strcmp(key, "autostart")) {
        g_autofree char *path = autostart_path();
        g_string_append_c(result, g_file_test(path, G_FILE_TEST_EXISTS) ? '1' : '0');
    } else if (!strcmp(key, "secret")) {
        char *secret = secret_password_lookup_sync(&secrets, NULL, NULL, "name", id, NULL);
        size_t len = secret ? strlen(secret) : 0;
        if (len && len <= cap) memcpy(out, secret, len);
        secret_password_free(secret);
        return len;
    } else if (!strcmp(key, "screens")) {
        GdkDisplay *d = gdk_display_get_default();
        GdkMonitor *primary = gdk_display_get_primary_monitor(d);
        for (int pass = 0; pass < 2; ++pass) for (int i = 0; i < gdk_display_get_n_monitors(d); ++i) {
            GdkMonitor *monitor = gdk_display_get_monitor(d, i);
            if ((monitor == primary) != (pass == 0)) continue;
            GdkRectangle b;
            gdk_monitor_get_workarea(monitor, &b);
            if (result->len) g_string_append_c(result, '\n');
            g_string_append_printf(result, "%d %d %d %d", b.x, b.y, b.width, b.height);
        }
    } else {
        LyraWindow *w = g_hash_table_lookup(windows, id);
        if (!w) return 0;
        if (!strcmp(key, "url")) g_string_append(result, text(webkit_web_view_get_uri(w->view)));
        else if (!strcmp(key, "bounds")) {
            int x, y, width, height;
            gtk_window_get_position(GTK_WINDOW(w->window), &x, &y);
            gtk_window_get_size(GTK_WINDOW(w->window), &width, &height);
            g_string_printf(result, "%d %d %d %d", x, y, width, height);
        } else if (!strcmp(key, "flags")) {
            GdkWindow *native = gtk_widget_get_window(w->window);
            GdkWindowState state = native ? gdk_window_get_state(native) : 0;
            g_string_append_printf(result, "%s%s%s%s", gtk_widget_get_visible(w->window) ? "visible " : "",
                state & GDK_WINDOW_STATE_ICONIFIED ? "minimized " : "", state & GDK_WINDOW_STATE_MAXIMIZED ? "maximized " : "",
                state & GDK_WINDOW_STATE_FULLSCREEN ? "fullscreen " : "");
            if (result->len) g_string_truncate(result, result->len - 1);
        }
    }
    if (result->len && result->len <= cap) memcpy(out, result->str, result->len);
    return result->len;
}
