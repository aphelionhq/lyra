/* Win32 and Evergreen WebView2. Browser callbacks and the ABI share one STA. */
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include "host.h"
#include "tray_icon.h"
#include <windows.h>
#include <commdlg.h>
#include <shellapi.h>
#include <shellscalingapi.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <shlwapi.h>
#include <wincred.h>
#include <wrl.h>
#include <WebView2.h>
#include <WebView2EnvironmentOptions.h>
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <deque>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Make;
using std::string;
using std::wstring;

static constexpr wchar_t app_id[] = L"dev.aphelion.lyra";
static constexpr wchar_t run_key[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";
static constexpr wchar_t csp[] = L"Content-Security-Policy: default-src 'self'; img-src 'self' https: data:; style-src 'self'; script-src 'self'; connect-src ipc: http://ipc.localhost\r\nX-Content-Type-Options: nosniff\r\nContent-Type: ";
static constexpr size_t max_message = 1024 * 1024;
static constexpr ULONG_PTR launch_id = 0x4c595241;
static constexpr UINT tray_message = WM_APP + 1;

struct Window {
    string label;
    HWND hwnd = nullptr;
    ComPtr<ICoreWebView2Controller> controller;
    ComPtr<ICoreWebView2> view;
    wstring url, script, agent;
    int min_width = 1, min_height = 1;
    int show = SW_SHOWNORMAL;
    bool devtools = false;
    bool navigating = false;
    ~Window() { if (controller) controller->Close(); if (hwnd) DestroyWindow(hwnd); }
};
static std::unordered_map<string, std::shared_ptr<Window>> windows;
static std::unordered_map<string, string> assets, scripts;
static std::unordered_map<string, std::vector<wstring>> rules, main_rules;
static std::unordered_map<int, string> shortcuts;
static std::deque<string> events;
static HWND receiver;
static HANDLE instance, wake_event, receiver_ready;
static bool exiting;
static wstring exe, webview_version;
static ComPtr<ICoreWebView2Environment> environment;
static HMENU tray_menu;
static HICON icon;
static HICON tray_icon;
static std::vector<string> tray_items;
static UINT taskbar_created;

static string bytes(const uint8_t *p, size_t n) { return n ? string(reinterpret_cast<const char *>(p), n) : string(); }
static wstring wide(const string &s) {
    if (s.empty() || s.size() > INT_MAX) return {};
    int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, s.data(), static_cast<int>(s.size()), nullptr, 0);
    wstring out(n, L'\0');
    if (n) MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, s.data(), static_cast<int>(s.size()), &out[0], n);
    return out;
}
static string utf8(const wstring &s) {
    if (s.empty() || s.size() > INT_MAX) return {};
    int n = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, s.data(), static_cast<int>(s.size()), nullptr, 0, nullptr, nullptr);
    string out(n, '\0');
    if (n) WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, s.data(), static_cast<int>(s.size()), &out[0], n, nullptr, nullptr);
    return out;
}
static wstring take(LPWSTR p) { wstring s = p ? p : L""; CoTaskMemFree(p); return s; }
static bool field_id(const string &id) { return !id.empty() && id.find_first_of("\r\n\t") == string::npos; }
static void event(const char *type, const string &label = {}, string detail = {}, const string &body = {}) {
    for (char &c : detail) if (c == '\r' || c == '\n' || c == '\t') c = ' ';
    events.emplace_back(type + string("\t") + label + "\t" + detail + "\n" + body);
}
static std::vector<string> split(const string &s, char sep) {
    std::vector<string> out;
    for (size_t start = 0;;) {
        const size_t end = s.find(sep, start);
        out.push_back(s.substr(start, end == string::npos ? end : end - start));
        if (end == string::npos) return out;
        start = end + 1;
    }
}
static void links(const string &args, bool first = false) {
    auto list = split(args, '\n');
    if (first && std::find(list.begin(), list.end(), "--lyra-native-restart") != list.end()) return;
    for (const auto &arg : list)
        if (!_strnicmp(arg.c_str(), "lyra://", 7) || !_strnicmp(arg.c_str(), "ytmd://", 7)) event("link", {}, {}, arg);
}
static string theme() {
    DWORD light = 1, n = sizeof(light);
    RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
                 L"AppsUseLightTheme", RRF_RT_REG_DWORD, nullptr, &light, &n);
    return light ? "light" : "dark";
}

struct Uri { wstring scheme, host, path; };
static Uri parse_uri(const wstring &s) {
    auto scheme = s.find(L"://");
    if (!scheme || scheme == wstring::npos || s.find_first_of(L"\\\r\n\t ") != wstring::npos) return {};
    if (!((s[0] >= L'a' && s[0] <= L'z') || (s[0] >= L'A' && s[0] <= L'Z')) ||
        s.substr(0, scheme).find_first_not_of(L"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+.-") != wstring::npos) return {};
    for (auto i = s.find(L'%'); i != wstring::npos; i = s.find(L'%', i + 3))
        if (i + 2 >= s.size() || !iswxdigit(s[i + 1]) || !iswxdigit(s[i + 2])) return {};
    auto start = scheme + 3, end = s.find_first_of(L"/?#", start);
    auto host = s.substr(start, end == wstring::npos ? end : end - start);
    if (host.empty() || host.find_first_of(L"@%:") != wstring::npos) return {};
    return {s.substr(0, scheme), host, end == wstring::npos || s[end] != L'/' ? L"/" : s.substr(end, s.find_first_of(L"?#", end) - end)};
}
static bool about(const wstring &s) { return s == L"about:blank" || s == L"about:srcdoc"; }
static bool valid_rule(const wstring &s) {
    if (about(s)) return true;
    auto host = parse_uri(s).host;
    if (host.rfind(L"*.", 0) == 0) host.erase(0, 2);
    return !host.empty() && host.find(L'*') == wstring::npos;
}
static bool matches(const std::vector<wstring> &list, const wstring &url, const Uri &u) {
    if (about(url)) return std::find(list.begin(), list.end(), url) != list.end();
    if (u.host.empty()) return false;
    for (const auto &rule : list) {
        Uri r = parse_uri(rule);
        if (r.host.empty() || _wcsicmp(u.scheme.c_str(), r.scheme.c_str())) continue;
        if (r.path.back() == L'/' ? u.path.rfind(r.path, 0) != 0 : u.path != r.path) continue;
        if (r.host.rfind(L"*.", 0) == 0) {
            wstring domain = r.host.substr(1);
            if (!_wcsicmp(u.host.c_str(), domain.c_str() + 1) ||
                (u.host.size() > domain.size() && !_wcsicmp(u.host.c_str() + u.host.size() - domain.size(), domain.c_str()))) return true;
        } else if (!_wcsicmp(u.host.c_str(), r.host.c_str())) return true;
    }
    return false;
}
static bool allowed(const string &label, const wstring &url, bool main) {
    auto u = parse_uri(url);
    auto base = rules.find(label);
    auto extra = main_rules.find(label);
    return (base == rules.end() ? !_wcsicmp(u.scheme.c_str(), L"lyra") && !_wcsicmp(u.host.c_str(), L"app")
        : matches(base->second, url, u)) && (!main || extra == main_rules.end() || matches(extra->second, url, u));
}
static const wchar_t *mime(const string &path) {
    const auto ext = path.find_last_of('.');
    if (ext == string::npos) return L"application/octet-stream";
    const string s = path.substr(ext);
    if (s == ".html") return L"text/html; charset=utf-8";
    if (s == ".js") return L"text/javascript; charset=utf-8";
    if (s == ".css") return L"text/css; charset=utf-8";
    if (s == ".png") return L"image/png";
    if (s == ".svg") return L"image/svg+xml";
    return L"application/octet-stream";
}
static HRESULT asset_request(ICoreWebView2WebResourceRequestedEventArgs *args) {
    ComPtr<ICoreWebView2WebResourceRequest> request;
    LPWSTR p = nullptr, m = nullptr;
    if (FAILED(args->get_Request(&request))) return E_FAIL;
    request->get_Uri(&p);
    request->get_Method(&m);
    Uri uri = parse_uri(take(p));
    wstring method = take(m);
    string path = uri.path.empty() ? "" : utf8(uri.path.substr(1));
    auto item = uri.scheme == L"lyra" && !_wcsicmp(uri.host.c_str(), L"app") && method == L"GET" ? assets.find(path) : assets.end();
    ComPtr<IStream> stream;
    if (item != assets.end()) {
        const string &data = item->second;
        stream.Attach(SHCreateMemStream(reinterpret_cast<const BYTE *>(data.data()), static_cast<UINT>(data.size())));
        if (!stream) return E_OUTOFMEMORY;
    }
    const wstring headers = csp + wstring(mime(path));
    ComPtr<ICoreWebView2WebResourceResponse> response;
    const bool found = item != assets.end();
    HRESULT hr = environment->CreateWebResourceResponse(stream.Get(), found ? 200 : 404, found ? L"OK" : L"Not Found", headers.c_str(), &response);
    return FAILED(hr) ? hr : args->put_Response(response.Get());
}

static void resize(Window &w) {
    RECT b;
    if (w.controller && GetClientRect(w.hwnd, &b)) w.controller->put_Bounds(b);
}
static UINT dpi(HWND hwnd) { UINT value = GetDpiForWindow(hwnd); return value ? value : 96; }
static int px(HWND hwnd, int n) { return MulDiv(n, dpi(hwnd), 96); }
static int dp(HWND hwnd, int n) { return MulDiv(n, 96, dpi(hwnd)); }
static HICON make_tray_icon(bool white) {
    uint8_t rgba[LYRA_TRAY_SIZE * LYRA_TRAY_SIZE * 4];
    lyra_tray_pixels(white ? 255 : 0, rgba);
    BITMAPINFO bmi{};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = LYRA_TRAY_SIZE;
    bmi.bmiHeader.biHeight = -LYRA_TRAY_SIZE;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    void *bits = nullptr;
    HBITMAP color = CreateDIBSection(nullptr, &bmi, DIB_RGB_COLORS, &bits, nullptr, 0);
    uint8_t mask_bits[LYRA_TRAY_SIZE * ((LYRA_TRAY_SIZE + 15) / 16) * 2]{};
    HBITMAP mask = CreateBitmap(LYRA_TRAY_SIZE, LYRA_TRAY_SIZE, 1, 1, mask_bits);
    HICON result = nullptr;
    if (color && mask) {
        auto *dest = static_cast<uint8_t *>(bits);
        for (size_t i = 0; i < sizeof(rgba); i += 4) {
            dest[i] = dest[i + 1] = dest[i + 2] = white ? rgba[i + 3] : 0;
            dest[i + 3] = rgba[i + 3];
        }
        ICONINFO info{TRUE, 0, 0, mask, color};
        result = CreateIconIndirect(&info);
    }
    if (mask) DeleteObject(mask);
    if (color) DeleteObject(color);
    return result;
}
static bool set_tray_icon(DWORD action, HICON glyph) {
    NOTIFYICONDATAW data{};
    data.cbSize = sizeof(data);
    data.hWnd = receiver;
    data.uID = 1;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = tray_message;
    data.hIcon = glyph;
    wcscpy_s(data.szTip, L"Lyra");
    return Shell_NotifyIconW(action, &data) != FALSE;
}
static LRESULT CALLBACK wndproc(HWND hwnd, UINT message, WPARAM wp, LPARAM lp) {
    if (message == WM_NCCREATE)
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(reinterpret_cast<CREATESTRUCTW *>(lp)->lpCreateParams));
    auto *w = reinterpret_cast<Window *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (w) switch (message) {
        case WM_CLOSE: event("close", w->label); return 0;
        case WM_SIZE: resize(*w); event("moved", w->label); break;
        case WM_MOVE:
            if (w->controller) w->controller->NotifyParentWindowPositionChanged();
            event("moved", w->label); break;
        case WM_GETMINMAXINFO: {
            auto *m = reinterpret_cast<MINMAXINFO *>(lp);
            m->ptMinTrackSize = {px(hwnd, w->min_width), px(hwnd, w->min_height)};
            return 0;
        }
        case WM_DPICHANGED: {
            const RECT &b = *reinterpret_cast<const RECT *>(lp);
            SetWindowPos(hwnd, nullptr, b.left, b.top, b.right - b.left, b.bottom - b.top, SWP_NOACTIVATE | SWP_NOZORDER);
            return 0;
        }
    }
    if (hwnd == receiver) {
        if (message == WM_COPYDATA) {
            const auto *copy = reinterpret_cast<const COPYDATASTRUCT *>(lp);
            if (!copy || copy->dwData != launch_id || copy->cbData > max_message || (copy->cbData && !copy->lpData)) return FALSE;
            auto args = bytes(static_cast<const uint8_t *>(copy->lpData), copy->cbData);
            if (args.find('\0') != string::npos || (!args.empty() && wide(args).empty())) return FALSE;
            event("launch", {}, {}, args); links(args);
            return TRUE;
        }
        if (message == WM_HOTKEY) {
            auto key = shortcuts.find(static_cast<int>(wp));
            if (key != shortcuts.end()) event("shortcut", key->second);
            return 0;
        }
        if (message == tray_message) {
            if (lp == WM_LBUTTONUP) event("menu", "tray");
            if (lp == WM_RBUTTONUP && tray_menu) {
                POINT p;
                GetCursorPos(&p);
                SetForegroundWindow(hwnd);
                auto selected = TrackPopupMenu(tray_menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, 0, hwnd, nullptr);
                if (selected > 0 && static_cast<size_t>(selected) <= tray_items.size()) event("menu", tray_items[selected - 1]);
                PostMessageW(hwnd, WM_NULL, 0, 0);
            }
            return 0;
        }
        if (message == taskbar_created && tray_menu) set_tray_icon(NIM_ADD, tray_icon);
        if (message == WM_SETTINGCHANGE || message == WM_THEMECHANGED) event("theme", {}, theme());
        if (message == WM_CLOSE || (message == WM_ENDSESSION && wp)) { event("quit"); return 0; }
    }
    return DefWindowProcW(hwnd, message, wp, lp);
}

static bool install_policy(Window &w) {
    auto *v = w.view.Get();
    ComPtr<ICoreWebView2_22> resources;
    ComPtr<ICoreWebView2_4> downloads;
    ComPtr<ICoreWebView2_18> protocols;
    EventRegistrationToken token;
    if (FAILED(w.view.As(&resources)) || FAILED(w.view.As(&downloads)) || FAILED(w.view.As(&protocols))) return false;
    return SUCCEEDED(v->add_NavigationStarting(Callback<ICoreWebView2NavigationStartingEventHandler>([&w](ICoreWebView2 *, ICoreWebView2NavigationStartingEventArgs *a) -> HRESULT {
        LPWSTR p = nullptr;
        a->get_Uri(&p);
        auto url = take(p);
        if (!allowed(w.label, url, true)) { event("external", w.label, {}, utf8(url)); return a->put_Cancel(TRUE); }
        w.url = url;
        w.navigating = true;
        event("load", w.label, "started", utf8(url));
        return S_OK;
    }).Get(), &token)) &&
    SUCCEEDED(v->add_FrameNavigationStarting(Callback<ICoreWebView2NavigationStartingEventHandler>([&w](ICoreWebView2 *, ICoreWebView2NavigationStartingEventArgs *a) -> HRESULT {
        LPWSTR p = nullptr;
        a->get_Uri(&p);
        return allowed(w.label, take(p), false) ? S_OK : a->put_Cancel(TRUE);
    }).Get(), &token)) &&
    SUCCEEDED(v->add_NavigationCompleted(Callback<ICoreWebView2NavigationCompletedEventHandler>([&w](ICoreWebView2 *, ICoreWebView2NavigationCompletedEventArgs *a) -> HRESULT {
        BOOL ok = FALSE;
        a->get_IsSuccess(&ok);
        COREWEBVIEW2_WEB_ERROR_STATUS status{};
        a->get_WebErrorStatus(&status);
        if (w.navigating && status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED) {
            w.navigating = false;
            event("load", w.label, ok ? "finished" : "failed", utf8(w.url));
        }
        return S_OK;
    }).Get(), &token)) &&
    SUCCEEDED(v->add_SourceChanged(Callback<ICoreWebView2SourceChangedEventHandler>([&w](ICoreWebView2 *sender, ICoreWebView2SourceChangedEventArgs *) -> HRESULT {
        LPWSTR p = nullptr;
        if (SUCCEEDED(sender->get_Source(&p))) w.url = take(p);
        return S_OK;
    }).Get(), &token)) &&
    /* The view's event is main-frame only. Do not subscribe to the frame's event. */
    SUCCEEDED(v->add_WebMessageReceived(Callback<ICoreWebView2WebMessageReceivedEventHandler>([&w](ICoreWebView2 *, ICoreWebView2WebMessageReceivedEventArgs *a) -> HRESULT {
        LPWSTR source = nullptr, message = nullptr;
        if (FAILED(a->get_Source(&source))) return S_OK;
        auto url = take(source);
        if (!allowed(w.label, url, true) || FAILED(a->TryGetWebMessageAsString(&message))) return S_OK;
        auto body = take(message);
        if (body.size() <= max_message) {
            auto s = utf8(body);
            if (!s.empty() && s.size() <= max_message) event("message", w.label, utf8(url), s);
        }
        return S_OK;
    }).Get(), &token)) &&
    SUCCEEDED(v->add_NewWindowRequested(Callback<ICoreWebView2NewWindowRequestedEventHandler>([&w](ICoreWebView2 *, ICoreWebView2NewWindowRequestedEventArgs *a) -> HRESULT {
        LPWSTR p = nullptr;
        a->get_Uri(&p);
        event("external", w.label, {}, utf8(take(p)));
        return a->put_Handled(TRUE);
    }).Get(), &token)) &&
    SUCCEEDED(v->add_PermissionRequested(Callback<ICoreWebView2PermissionRequestedEventHandler>([](ICoreWebView2 *, ICoreWebView2PermissionRequestedEventArgs *a) -> HRESULT {
        ComPtr<ICoreWebView2PermissionRequestedEventArgs3> args;
        if (SUCCEEDED(a->QueryInterface(IID_PPV_ARGS(&args)))) args->put_SavesInProfile(FALSE);
        return a->put_State(COREWEBVIEW2_PERMISSION_STATE_DENY);
    }).Get(), &token)) &&
    SUCCEEDED(downloads->add_DownloadStarting(Callback<ICoreWebView2DownloadStartingEventHandler>([](ICoreWebView2 *, ICoreWebView2DownloadStartingEventArgs *a) -> HRESULT {
        a->put_Handled(TRUE); return a->put_Cancel(TRUE);
    }).Get(), &token)) &&
    SUCCEEDED(protocols->add_LaunchingExternalUriScheme(Callback<ICoreWebView2LaunchingExternalUriSchemeEventHandler>([](ICoreWebView2 *, ICoreWebView2LaunchingExternalUriSchemeEventArgs *a) -> HRESULT {
        return a->put_Cancel(TRUE);
    }).Get(), &token)) &&
    SUCCEEDED(resources->AddWebResourceRequestedFilterWithRequestSourceKinds(L"lyra:*", COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL)) &&
    SUCCEEDED(v->add_WebResourceRequested(Callback<ICoreWebView2WebResourceRequestedEventHandler>([](ICoreWebView2 *, ICoreWebView2WebResourceRequestedEventArgs *a) { return asset_request(a); }).Get(), &token));
}

static string field(const std::vector<string> &opts, const string &key, const string &fallback = {}) {
    const auto prefix = key + '=';
    for (const auto &line : opts) if (line.rfind(prefix, 0) == 0) return line.substr(prefix.size());
    return fallback;
}
static int number(const std::vector<string> &opts, const string &key, int fallback, int min = 0, int max = 1) {
    auto s = field(opts, key);
    char *end = nullptr;
    long n = strtol(s.c_str(), &end, 10);
    return s.empty() || *end || n < min || n > max ? fallback : static_cast<int>(n);
}
static void fail_open(const std::shared_ptr<Window> &w) {
    event("load", w->label, "failed", utf8(w->url));
    auto it = windows.find(w->label);
    if (it != windows.end() && it->second == w) windows.erase(it);
}
static int open_window(const string &id, const string &value) {
    if (!field_id(id) || windows.count(id)) return LYRA_FAILED;
    auto w = std::make_shared<Window>();
    w->label = id;
    auto opts = split(value, '\n');
    w->url = wide(field(opts, "url"));
    if (!allowed(id, w->url, true)) return LYRA_FAILED;
    auto script = scripts.find(id);
    if (script != scripts.end()) w->script = L"(()=>{if(window===window.top){\n" + wide(script->second) + L"\n}})();";
    w->agent = wide(field(opts, "user_agent"));
    w->devtools = number(opts, "devtools", 0) != 0;
    w->min_width = number(opts, "min_width", 1, 1, 8192);
    w->min_height = number(opts, "min_height", 1, 1, 8192);
    w->show = !number(opts, "visible", 1) ? SW_HIDE : number(opts, "minimized", 0) ? SW_SHOWMINIMIZED :
        number(opts, "maximized", 0) ? SW_SHOWMAXIMIZED : SW_SHOWNORMAL;
    DWORD style = number(opts, "decorations", 1) ? WS_OVERLAPPEDWINDOW : WS_POPUP;
    if (!number(opts, "resizable", 1)) style &= ~(WS_THICKFRAME | WS_MAXIMIZEBOX);
    DWORD exstyle = number(opts, "on_top", 0) ? WS_EX_TOPMOST : 0;
    const int x = number(opts, "x", CW_USEDEFAULT, -32768, 32767), y = number(opts, "y", CW_USEDEFAULT, -32768, 32767);
    const int width = number(opts, "width", 1024, 1, 8192), height = number(opts, "height", 720, 1, 8192);
    w->hwnd = CreateWindowExW(exstyle, app_id, wide(field(opts, "title", "Lyra")).c_str(), style,
        x, y, width, height, nullptr, nullptr, GetModuleHandleW(nullptr), w.get());
    if (!w->hwnd) return LYRA_FAILED;
    if (dpi(w->hwnd) != 96) SetWindowPos(w->hwnd, nullptr, 0, 0, px(w->hwnd, width), px(w->hwnd, height), SWP_NOMOVE | SWP_NOZORDER);
    windows.emplace(id, w);
    std::weak_ptr<Window> weak = w;
    HRESULT hr = environment->CreateCoreWebView2Controller(w->hwnd,
        Callback<ICoreWebView2CreateCoreWebView2ControllerCompletedHandler>([weak](HRESULT result, ICoreWebView2Controller *controller) -> HRESULT {
            auto w = weak.lock();
            if (!w) { if (controller) controller->Close(); return S_OK; }
            if (FAILED(result) || !controller) { fail_open(w); return S_OK; }
            w->controller = controller;
            if (FAILED(controller->get_CoreWebView2(&w->view)) || !install_policy(*w)) { fail_open(w); return S_OK; }
            ComPtr<ICoreWebView2Settings> settings;
            if (FAILED(w->view->get_Settings(&settings))) { fail_open(w); return S_OK; }
            settings->put_AreDevToolsEnabled(w->devtools);
            settings->put_AreDefaultScriptDialogsEnabled(FALSE);
            if (!w->agent.empty()) {
                ComPtr<ICoreWebView2Settings2> s;
                if (SUCCEEDED(settings.As(&s))) s->put_UserAgent(w->agent.c_str());
            }
            resize(*w);
            if (w->script.empty()) {
                if (FAILED(w->view->Navigate(w->url.c_str()))) fail_open(w);
            } else if (FAILED(w->view->AddScriptToExecuteOnDocumentCreated(w->script.c_str(),
                Callback<ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler>([weak](HRESULT status, PCWSTR) -> HRESULT {
                    auto w = weak.lock();
                    if (w && (FAILED(status) || FAILED(w->view->Navigate(w->url.c_str())))) fail_open(w);
                    return S_OK;
                }).Get()))) fail_open(w);
            return S_OK;
        }).Get());
    if (FAILED(hr)) { windows.erase(id); return LYRA_FAILED; }
    scripts.erase(id);
    ShowWindow(w->hwnd, w->show);
    return LYRA_OK;
}

static bool dispatch() {
    MSG msg;
    if (!PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) return false;
    if (msg.message == WM_QUIT) event("quit");
    else { TranslateMessage(&msg); DispatchMessageW(&msg); }
    return true;
}

int32_t lyra_host_init(const uint8_t *dir, size_t dn, const uint8_t *args, size_t an) {
    if (an > max_message) return LYRA_FAILED;
    const auto path = wide(bytes(dir, dn));
    if (path.empty() || path.find(L'\0') != wstring::npos) return LYRA_FAILED;
    instance = CreateMutexW(nullptr, FALSE, L"Local\\dev.aphelion.lyra.instance");
    if (!instance) return LYRA_FAILED;
    bool second = GetLastError() == ERROR_ALREADY_EXISTS;
    receiver_ready = CreateEventW(nullptr, TRUE, FALSE, L"Local\\dev.aphelion.lyra.receiver");
    if (!receiver_ready) return LYRA_FAILED;
    if (second) {
        if (WaitForSingleObject(receiver_ready, 5000) != WAIT_OBJECT_0) return LYRA_FAILED;
        HWND other = FindWindowW(app_id, app_id);
        COPYDATASTRUCT message{launch_id, static_cast<DWORD>(an), const_cast<uint8_t *>(args)};
        DWORD_PTR accepted = 0;
        return other && SendMessageTimeoutW(other, WM_COPYDATA, 0, reinterpret_cast<LPARAM>(&message), SMTO_ABORTIFHUNG | SMTO_BLOCK, 5000, &accepted) && accepted
            ? LYRA_SECOND_INSTANCE : LYRA_FAILED;
    }
    if (!CreateDirectoryW(path.c_str(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS) return LYRA_FAILED;
    wake_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!wake_event || FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) return LYRA_FAILED;
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    SetCurrentProcessExplicitAppUserModelID(app_id);
    wchar_t executable[32768];
    DWORD length = GetModuleFileNameW(nullptr, executable, ARRAYSIZE(executable));
    if (!length || length == ARRAYSIZE(executable)) return LYRA_FAILED;
    exe.assign(executable, length);
    const wstring icon_path = exe.substr(0, exe.find_last_of(L"\\/") + 1) + L"Lyra.ico";
    icon = static_cast<HICON>(LoadImageW(nullptr, icon_path.c_str(), IMAGE_ICON, 0, 0, LR_LOADFROMFILE | LR_DEFAULTSIZE));
    if (!icon) icon = LoadIconW(nullptr, MAKEINTRESOURCEW(32512));
    taskbar_created = RegisterWindowMessageW(L"TaskbarCreated");
    WNDCLASSW wc{};
    wc.lpfnWndProc = wndproc;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.hIcon = icon;
    wc.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
    wc.lpszClassName = app_id;
    if (!RegisterClassW(&wc)) return LYRA_FAILED;
    receiver = CreateWindowExW(WS_EX_TOOLWINDOW, app_id, app_id, WS_POPUP, 0, 0, 0, 0, nullptr, nullptr, wc.hInstance, nullptr);
    if (!receiver || !SetEvent(receiver_ready)) return LYRA_FAILED;
    auto options = Make<CoreWebView2EnvironmentOptions>();
    auto scheme = Make<CoreWebView2CustomSchemeRegistration>(L"lyra");
    if (!options || !scheme || FAILED(scheme->put_HasAuthorityComponent(TRUE)) || FAILED(scheme->put_TreatAsSecure(TRUE))) return LYRA_FAILED;
    ComPtr<ICoreWebView2EnvironmentOptions4> options4;
    ICoreWebView2CustomSchemeRegistration *schemes[] = {scheme.Get()};
    if (FAILED(options.As(&options4)) || FAILED(options4->SetCustomSchemeRegistrations(1, schemes))) return LYRA_FAILED;
    auto status = std::make_shared<HRESULT>(E_PENDING);
    auto profile = path + L"\\webview2";
    auto hr = CreateCoreWebView2EnvironmentWithOptions(nullptr, profile.c_str(), options.Get(),
        Callback<ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler>([status](HRESULT result, ICoreWebView2Environment *env) -> HRESULT {
            if (SUCCEEDED(result)) environment = env;
            *status = result;
            return S_OK;
        }).Get());
    if (FAILED(hr)) return hr == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) ? LYRA_UNSUPPORTED : LYRA_FAILED;
    const auto deadline = GetTickCount64() + 30000;
    while (*status == E_PENDING) {
        const auto now = GetTickCount64();
        if (now >= deadline) return LYRA_FAILED;
        if (!dispatch() && MsgWaitForMultipleObjectsEx(0, nullptr, static_cast<DWORD>(deadline - now), QS_ALLINPUT, MWMO_INPUTAVAILABLE) == WAIT_FAILED) return LYRA_FAILED;
    }
    if (!environment) return *status == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) ? LYRA_UNSUPPORTED : LYRA_FAILED;
    LPWSTR version = nullptr;
    if (SUCCEEDED(environment->get_BrowserVersionString(&version))) webview_version = take(version);
    auto initial = bytes(args, an);
    if (!initial.empty() && initial.find('\0') == string::npos && !wide(initial).empty()) links(initial, true);
    return LYRA_OK;
}
void lyra_host_wake(void) { if (wake_event) SetEvent(wake_event); }
uint64_t lyra_host_pump(uint32_t ms, uint8_t *out, size_t cap) {
    const auto deadline = GetTickCount64() + ms;
    while (!exiting && events.empty()) {
        if (WaitForSingleObject(wake_event, 0) == WAIT_OBJECT_0) break;
        if (dispatch()) { if (ms && ms != INFINITE && GetTickCount64() >= deadline) break; continue; }
        const auto now = GetTickCount64();
        if (ms != INFINITE && now >= deadline) break;
        if (MsgWaitForMultipleObjectsEx(1, &wake_event, ms == INFINITE ? INFINITE : static_cast<DWORD>(deadline - now),
            QS_ALLINPUT, MWMO_INPUTAVAILABLE) != WAIT_OBJECT_0 + 1) break;
    }
    if (exiting || events.empty()) return 0;
    const size_t n = events.front().size();
    if (n <= cap) { memcpy(out, events.front().data(), n); events.pop_front(); }
    return n;
}

static int set_tray(const string &value) {
    auto lines = split(value, '\n');
    const auto &style = lines.front();
    if (style != "style=0" && style != "style=1" && style != "style=2") return LYRA_FAILED;
    HMENU menu = CreatePopupMenu();
    if (!menu) return LYRA_FAILED;
    std::vector<string> items;
    for (size_t i = 1; i < lines.size(); ++i) {
        if (lines[i] == "-") { AppendMenuW(menu, MF_SEPARATOR, 0, nullptr); continue; }
        auto parts = split(lines[i], '\t');
        if (parts.size() != 3 || !field_id(parts[0])) continue;
        items.push_back(parts[0]);
        AppendMenuW(menu, MF_STRING | (parts[2] == "1" ? MF_ENABLED : MF_GRAYED), items.size(), wide(parts[1]).c_str());
    }
    HICON glyph = make_tray_icon(style == "style=1" || (style == "style=0" && theme() == "dark"));
    if (!glyph || !set_tray_icon(tray_menu ? NIM_MODIFY : NIM_ADD, glyph)) {
        if (glyph) DestroyIcon(glyph);
        DestroyMenu(menu);
        return LYRA_UNSUPPORTED;
    }
    if (tray_icon) DestroyIcon(tray_icon);
    tray_icon = glyph;
    if (tray_menu) DestroyMenu(tray_menu);
    tray_menu = menu;
    tray_items = std::move(items);
    return LYRA_OK;
}
static int shortcut(const string &id, const string &value) {
    if (!field_id(id)) return LYRA_FAILED;
    UINT mods = MOD_NOREPEAT, key = 0;
    auto parts = split(value, '+');
    for (auto &s : parts) for (char &c : s) if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
    for (size_t i = 0; i + 1 < parts.size(); ++i) {
        const auto &s = parts[i];
        UINT flag = s == "commandorcontrol" || s == "cmdorctrl" || s == "ctrl" || s == "control" ? MOD_CONTROL :
            s == "shift" ? MOD_SHIFT : s == "alt" || s == "option" ? MOD_ALT :
            s == "super" || s == "meta" || s == "command" || s == "cmd" ? MOD_WIN : 0;
        if (!flag || (mods & flag)) return LYRA_FAILED;
        mods |= flag;
    }
    const auto &s = parts.back();
    if (s.size() == 1 && s[0] >= 'a' && s[0] <= 'z') key = s[0] - 'a' + 'A';
    else if (s.size() == 1 && s[0] >= '0' && s[0] <= '9') key = s[0];
    else if (s.size() >= 2 && s[0] == 'f') {
        char *end;
        long n = strtol(s.c_str() + 1, &end, 10);
        if (!*end && n >= 1 && n <= 24) key = VK_F1 + static_cast<UINT>(n - 1);
    } else key = s == "mediaplaypause" ? VK_MEDIA_PLAY_PAUSE : s == "medianexttrack" ? VK_MEDIA_NEXT_TRACK :
        s == "mediaprevioustrack" ? VK_MEDIA_PREV_TRACK : s == "mediastop" ? VK_MEDIA_STOP : s == "space" ? VK_SPACE :
        s == "up" ? VK_UP : s == "down" ? VK_DOWN : s == "left" ? VK_LEFT : s == "right" ? VK_RIGHT : s == "enter" ? VK_RETURN : 0;
    if (!key) return LYRA_FAILED;
    for (const auto &entry : shortcuts) if (entry.second == id) return LYRA_FAILED;
    const int slot = static_cast<int>(shortcuts.size()) + 1;
    if (slot >= 0xbfff || !RegisterHotKey(receiver, slot, mods, key)) return LYRA_FAILED;
    shortcuts.emplace(slot, id);
    return LYRA_OK;
}
static bool launch() {
    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION p{};
    wstring command = L"\"" + exe + L"\" --lyra-native-restart";
    if (!CreateProcessW(exe.c_str(), &command[0], nullptr, nullptr, FALSE, 0, nullptr, nullptr, &startup, &p)) return false;
    CloseHandle(p.hProcess);
    CloseHandle(p.hThread);
    return true;
}
static int autostart(const string &value) {
    if (value != "0" && value != "1") return LYRA_FAILED;
    HKEY key;
    if (RegCreateKeyExW(HKEY_CURRENT_USER, run_key, 0, nullptr, 0, KEY_SET_VALUE, nullptr, &key, nullptr) != ERROR_SUCCESS) return LYRA_FAILED;
    const wstring command = L"\"" + exe + L"\"";
    const auto status = value == "1" ? RegSetValueExW(key, app_id, 0, REG_SZ,
        reinterpret_cast<const BYTE *>(command.c_str()), static_cast<DWORD>((command.size() + 1) * sizeof(wchar_t))) : RegDeleteValueW(key, app_id);
    RegCloseKey(key);
    return status == ERROR_SUCCESS || (value == "0" && status == ERROR_FILE_NOT_FOUND) ? LYRA_OK : LYRA_FAILED;
}
static int pick(const string &id, const string &extension) {
    if (!field_id(id) || extension.find_first_not_of("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789") != string::npos) return LYRA_FAILED;
    wchar_t path[32768]{};
    wstring filter = L"Files";
    filter += L'\0'; filter += L"*." + wide(extension); filter += L'\0'; filter += L'\0';
    OPENFILENAMEW dialog{};
    dialog.lStructSize = sizeof(dialog);
    dialog.hwndOwner = GetActiveWindow();
    dialog.lpstrFilter = filter.c_str();
    dialog.lpstrFile = path;
    dialog.nMaxFile = ARRAYSIZE(path);
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
    bool found = GetOpenFileNameW(&dialog) != FALSE;
    if (!found && CommDlgExtendedError()) return LYRA_FAILED;
    event("file", id, {}, found ? utf8(path) : "");
    return LYRA_OK;
}

static int progress(HWND window, const string &value) {
    auto fields = split(value, ' ');
    TBPFLAG state = TBPF_NOPROGRESS;
    unsigned long percent = 0;
    if (value != "none") {
        if (fields.size() != 2 || fields[1].empty() || fields[1].find_first_not_of("0123456789") != string::npos)
            return LYRA_FAILED;
        if (fields[0] == "normal") state = TBPF_NORMAL;
        else if (fields[0] == "paused") state = TBPF_PAUSED;
        else return LYRA_FAILED;
        percent = strtoul(fields[1].c_str(), nullptr, 10);
        if (percent > 100) return LYRA_FAILED;
    }
    ComPtr<ITaskbarList3> bar;
    if (FAILED(CoCreateInstance(__uuidof(TaskbarList), nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&bar))) || FAILED(bar->HrInit()))
        return LYRA_UNSUPPORTED;
    if (FAILED(bar->SetProgressState(window, state))) return LYRA_FAILED;
    return state == TBPF_NOPROGRESS || SUCCEEDED(bar->SetProgressValue(window, percent, 100)) ? LYRA_OK : LYRA_FAILED;
}

int32_t lyra_host_call(const uint8_t *op, size_t on, const uint8_t *target, size_t tn, const uint8_t *data, size_t dn) {
    if (exiting || !environment) return LYRA_FAILED;
    const auto name = bytes(op, on), id = bytes(target, tn);
    if (name.find('\0') != string::npos || id.find('\0') != string::npos) return LYRA_FAILED;
    if (name == "asset") {
        if (id.empty() || id[0] == '/' || id.find_first_of("?#\\") != string::npos || dn > UINT_MAX) return LYRA_FAILED;
        assets[id] = bytes(data, dn);
        return LYRA_OK;
    }
    if (name == "secret") {
        wstring key = wstring(app_id) + L"/" + wide(id);
        if (id.empty() || wide(id).empty() || dn > CRED_MAX_CREDENTIAL_BLOB_SIZE) return LYRA_FAILED;
        if (!dn) return CredDeleteW(key.c_str(), CRED_TYPE_GENERIC, 0) || GetLastError() == ERROR_NOT_FOUND ? LYRA_OK : LYRA_FAILED;
        CREDENTIALW credential{};
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = &key[0];
        credential.CredentialBlobSize = static_cast<DWORD>(dn);
        credential.CredentialBlob = const_cast<BYTE *>(data);
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        return CredWriteW(&credential, 0) ? LYRA_OK : LYRA_FAILED;
    }
    const auto value = bytes(data, dn);
    if (value.find('\0') != string::npos || (!value.empty() && wide(value).empty())) return LYRA_FAILED;
    if (name == "frames" || name == "main_frames") {
        if (!field_id(id)) return LYRA_FAILED;
        std::vector<wstring> list;
        for (const auto &line : split(value, '\n')) {
            if (line.empty()) continue;
            auto rule = wide(line);
            if (!valid_rule(rule)) return LYRA_FAILED;
            list.push_back(std::move(rule));
        }
        (name == "frames" ? rules : main_rules)[id] = std::move(list);
    } else if (name == "script") {
        if (windows.count(id)) return LYRA_FAILED;
        scripts[id] = value;
    } else if (name == "open") return open_window(id, value);
    else if (name == "exit") {
        exiting = true;
        windows.clear();
        if (tray_icon) { set_tray_icon(NIM_DELETE, tray_icon); DestroyIcon(tray_icon); tray_icon = nullptr; }
    }
    else if (name == "tray") return set_tray(value);
    else if (name == "shortcut") return shortcut(id, value);
    else if (name == "shortcut_clear") {
        for (const auto &entry : shortcuts) UnregisterHotKey(receiver, entry.first);
        shortcuts.clear();
    } else if (name == "autostart") return autostart(value);
    else if (name == "pick") return pick(id, value);
    else if (name == "restart") {
        ResetEvent(receiver_ready);
        CloseHandle(instance);
        instance = nullptr;
        DestroyWindow(receiver);
        receiver = nullptr;
        if (!launch()) { event("quit"); return LYRA_FAILED; }
        event("quit");
    } else if (name == "browser") {
        const auto url = wide(value);
        auto u = parse_uri(url);
        if (_wcsicmp(u.scheme.c_str(), L"https") || u.host.empty()) return LYRA_FAILED;
        return reinterpret_cast<INT_PTR>(ShellExecuteW(nullptr, L"open", url.c_str(), nullptr, nullptr, SW_SHOWNORMAL)) > 32 ? LYRA_OK : LYRA_FAILED;
    } else if (name == "appmenu" || name == "notify" || name == "free") return LYRA_UNSUPPORTED;
    else {
        auto it = windows.find(id);
        if (it == windows.end()) return LYRA_FAILED;
        auto &w = *it->second;
        if (name == "progress") return progress(w.hwnd, value);
        if (name == "show") ShowWindow(w.hwnd, SW_SHOW);
        else if (name == "hide") ShowWindow(w.hwnd, SW_HIDE);
        else if (name == "focus") { ShowWindow(w.hwnd, IsIconic(w.hwnd) ? SW_RESTORE : SW_SHOW); SetForegroundWindow(w.hwnd); }
        else if (name == "minimize") ShowWindow(w.hwnd, SW_MINIMIZE);
        else if (name == "drag") {
            POINT at;
            int button = GetSystemMetrics(SM_SWAPBUTTON) ? VK_RBUTTON : VK_LBUTTON;
            if (GetAsyncKeyState(button) < 0 && GetCursorPos(&at)) {
                ReleaseCapture();
                PostMessageW(w.hwnd, WM_NCLBUTTONDOWN, HTCAPTION, MAKELPARAM(at.x, at.y));
            }
        }
        else if (name == "unminimize") ShowWindow(w.hwnd, SW_RESTORE);
        else if (name == "close") windows.erase(it);
        else if (name == "title") SetWindowTextW(w.hwnd, wide(value).c_str());
        else if (name == "attention") { FLASHWINFO f{sizeof(f), w.hwnd, FLASHW_TRAY, 3, 0}; FlashWindowEx(&f); }
        else if (name == "bounds") {
            int x = 0, y = 0, width = 0, height = 0;
            char tail;
            bool center = sscanf(value.c_str(), "center %d %d %c", &width, &height, &tail) == 2;
            if ((!center && sscanf(value.c_str(), "%d %d %d %d %c", &x, &y, &width, &height, &tail) != 4) ||
                width < 1 || width > 8192 || height < 1 || height > 8192) return LYRA_FAILED;
            width = px(w.hwnd, width); height = px(w.hwnd, height);
            if (center) {
                MONITORINFO m{sizeof(m)};
                if (!GetMonitorInfoW(MonitorFromWindow(w.hwnd, MONITOR_DEFAULTTONEAREST), &m)) return LYRA_FAILED;
                x = m.rcWork.left + (m.rcWork.right - m.rcWork.left - width) / 2;
                y = m.rcWork.top + (m.rcWork.bottom - m.rcWork.top - height) / 2;
            } else { x = px(w.hwnd, x); y = px(w.hwnd, y); }
            return SetWindowPos(w.hwnd, nullptr, x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER) ? LYRA_OK : LYRA_FAILED;
        } else {
            if (!w.view) return LYRA_FAILED;
            HRESULT hr;
            if (name == "reload") hr = w.view->Reload();
            else if (name == "back") hr = w.view->GoBack();
            else if (name == "forward") hr = w.view->GoForward();
            else if (name == "eval") hr = w.view->ExecuteScript(wide(value).c_str(), nullptr);
            else if (name == "navigate") {
                auto url = wide(value);
                if (!allowed(w.label, url, true)) { event("external", id, {}, value); return LYRA_FAILED; }
                hr = w.view->Navigate(url.c_str());
            } else if (name == "zoom") {
                char *end;
                double n = strtod(value.c_str(), &end);
                if (*end || !std::isfinite(n) || n < 0.25 || n > 5) return LYRA_FAILED;
                hr = w.controller->put_ZoomFactor(n);
            } else return LYRA_UNSUPPORTED;
            return SUCCEEDED(hr) ? LYRA_OK : LYRA_FAILED;
        }
    }
    return LYRA_OK;
}

static string bounds(int x, int y, int width, int height) {
    return std::to_string(x) + ' ' + std::to_string(y) + ' ' + std::to_string(width) + ' ' + std::to_string(height);
}
static BOOL CALLBACK screen(HMONITOR monitor, HDC, LPRECT, LPARAM data) {
    auto &lines = *reinterpret_cast<std::vector<string> *>(data);
    MONITORINFO info{sizeof(info)};
    if (!GetMonitorInfoW(monitor, &info)) return TRUE;
    const auto &b = info.rcWork;
    UINT xdpi = 96, ydpi = 96;
    GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &xdpi, &ydpi);
    auto row = bounds(MulDiv(b.left, 96, xdpi), MulDiv(b.top, 96, ydpi),
        MulDiv(b.right - b.left, 96, xdpi), MulDiv(b.bottom - b.top, 96, ydpi));
    if (info.dwFlags & MONITORINFOF_PRIMARY) lines.insert(lines.begin(), std::move(row));
    else lines.push_back(std::move(row));
    return TRUE;
}
uint64_t lyra_host_query(const uint8_t *name, size_t nn, const uint8_t *target, size_t tn, uint8_t *out, size_t cap) {
    const auto key = bytes(name, nn), id = bytes(target, tn);
    string value;
    if (key == "theme") value = theme();
    else if (key == "exe") value = utf8(exe);
    else if (key == "webview") value = utf8(webview_version);
    else if (key == "autostart") value = RegGetValueW(HKEY_CURRENT_USER, run_key, app_id, RRF_RT_REG_SZ, nullptr, nullptr, nullptr) == ERROR_SUCCESS ? "1" : "0";
    else if (key == "secret") {
        if (id.empty() || id.find('\0') != string::npos || wide(id).empty()) return 0;
        auto target = wstring(app_id) + L"/" + wide(id);
        PCREDENTIALW c = nullptr;
        if (!CredReadW(target.c_str(), CRED_TYPE_GENERIC, 0, &c)) return 0;
        size_t n = c->CredentialBlobSize;
        if (n && n <= cap) memcpy(out, c->CredentialBlob, n);
        if (n) SecureZeroMemory(c->CredentialBlob, n);
        CredFree(c);
        return n;
    } else if (key == "screens") {
        std::vector<string> lines;
        EnumDisplayMonitors(nullptr, nullptr, screen, reinterpret_cast<LPARAM>(&lines));
        for (const auto &line : lines) { if (!value.empty()) value += '\n'; value += line; }
    } else {
        auto it = windows.find(id);
        if (it == windows.end()) return 0;
        auto &w = *it->second;
        if (key == "url") value = utf8(w.url);
        else if (key == "bounds") {
            RECT b;
            if (GetWindowRect(w.hwnd, &b)) value = bounds(dp(w.hwnd, b.left), dp(w.hwnd, b.top), dp(w.hwnd, b.right - b.left), dp(w.hwnd, b.bottom - b.top));
        } else if (key == "flags") {
            if (IsWindowVisible(w.hwnd)) value += "visible ";
            if (IsIconic(w.hwnd)) value += "minimized ";
            if (IsZoomed(w.hwnd)) value += "maximized ";
            if (!value.empty()) value.pop_back();
        }
    }
    if (!value.empty() && value.size() <= cap) memcpy(out, value.data(), value.size());
    return value.size();
}
