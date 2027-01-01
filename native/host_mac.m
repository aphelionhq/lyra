#import "host.h"
#include "tray_icon.h"
#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import <Security/Security.h>
#import <ServiceManagement/ServiceManagement.h>
#import <UserNotifications/UserNotifications.h>
#import <WebKit/WebKit.h>
#import <objc/message.h>
#include <fcntl.h>
#include <spawn.h>
#include <stdatomic.h>
#include <sys/stat.h>
#include <unistd.h>

static NSString *const AppID = @"dev.aphelion.lyra";
static NSString *const Safari = @"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
static NSString *const CSP = @"default-src 'self'; img-src 'self' https: data:; style-src 'self'; script-src 'self'; connect-src ipc: http://ipc.localhost";
static atomic_bool wakePending;
static NSMutableArray<NSData *> *events;
static NSMutableDictionary<NSString *, NSData *> *assets;
static NSMutableDictionary<NSString *, NSString *> *scripts;
static NSMutableDictionary<NSString *, NSArray<NSURLComponents *> *> *frames, *mainFrames;
static BOOL exited, pumping, posted;
static int instanceLock = -1;
static CFMessagePortRef instancePort;
static CFRunLoopSourceRef instanceSource, wakeSource;
static dispatch_once_t wakeOnce;
static const short PumpEvent = 0x4c59;

static NSString *text(const uint8_t *p, size_t n) {
    return n ? [[NSString alloc] initWithBytes:p length:n encoding:NSUTF8StringEncoding] : @"";
}
static NSArray<NSString *> *lines(NSString *s) { return [s componentsSeparatedByString:@"\n"]; }
static BOOL eventField(NSString *s) {
    return s && [s rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location == NSNotFound;
}
static void interruptPump(void) {
    if (!pumping || posted) return;
    posted = YES;
    [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint
        modifierFlags:0 timestamp:0 windowNumber:0 context:nil subtype:PumpEvent data1:0 data2:0] atStart:YES];
}
static void emit(NSString *type, NSString *label, NSString *detail, NSString *body) {
    if (exited || !eventField(label) || !eventField(detail)) return;
    NSString *wire = [NSString stringWithFormat:@"%@\t%@\t%@\n%@", type, label, detail, body ?: @""];
    [events addObject:[wire dataUsingEncoding:NSUTF8StringEncoding]];
    interruptPump();
}
static uint64_t copyValue(NSData *d, uint8_t *out, size_t cap) {
    if (d.length && d.length <= cap && out) memcpy(out, d.bytes, d.length);
    return d.length;
}
static BOOL bundled(void) {
    NSBundle *bundle = NSBundle.mainBundle;
    return [bundle.bundleURL.pathExtension.lowercaseString isEqual:@"app"] && [bundle.bundleIdentifier isEqual:AppID];
}
static NSString *executable(void) {
    return NSBundle.mainBundle.executableURL.URLByResolvingSymlinksInPath.path;
}
static NSString *theme(void) {
    return [[NSApp.effectiveAppearance bestMatchFromAppearancesWithNames:@[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]]
        isEqual:NSAppearanceNameDarkAqua] ? @"dark" : @"light";
}
static void emitLink(NSString *s) {
    NSURL *url = [NSURL URLWithString:s];
    NSString *scheme = url.scheme.lowercaseString;
    if (eventField(s) && ([scheme isEqual:@"lyra"] || [scheme isEqual:@"ytmd"]) &&
        [s.lowercaseString hasPrefix:[scheme stringByAppendingString:@"://"]]) emit(@"link", @"", @"", s);
}
static void argsLinks(NSString *args) { for (NSString *arg in lines(args)) emitLink(arg); }

static BOOL bareAuthority(NSURLComponents *c) {
    return c.host.length && !c.user && !c.password && !c.port;
}
static BOOL localURL(NSURLComponents *c) {
    return [c.scheme.lowercaseString isEqual:@"lyra"] && bareAuthority(c) && [c.host.lowercaseString isEqual:@"app"];
}
static BOOL assetPath(NSString *s) {
    if (!s.length || !eventField(s) || [s containsString:@"\\"]) return NO;
    for (NSString *part in [s componentsSeparatedByString:@"/"])
        if (!part.length || [part isEqual:@"."] || [part isEqual:@".."]) return NO;
    return YES;
}
static NSURLComponents *urlRule(NSString *s) {
    NSURLComponents *c = [NSURLComponents componentsWithString:s];
    if ([s isEqual:@"about:blank"] || [s isEqual:@"about:srcdoc"]) return c;
    NSString *h = c.host.lowercaseString;
    NSString *domain = [h hasPrefix:@"*."] ? [h substringFromIndex:2] : h;
    if (!eventField(s) || !c.scheme.length || !bareAuthority(c) || !domain.length || [domain containsString:@"*"]) return nil;
    return c;
}
static BOOL matches(NSURL *url, NSArray<NSURLComponents *> *rules) {
    NSURLComponents *u = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO];
    if (!rules) return localURL(u);
    if (u.user || u.password || u.port) return NO;
    for (NSURLComponents *r in rules) {
        if (![r.scheme.lowercaseString isEqual:u.scheme.lowercaseString]) continue;
        if ([r.scheme isEqual:@"about"]) {
            if ([r.string isEqual:u.string]) return YES;
            continue;
        }
        NSString *host = u.host.lowercaseString, *allowed = r.host.lowercaseString;
        if ([allowed hasPrefix:@"*."]) {
            NSString *suffix = [allowed substringFromIndex:1];
            if (![host hasSuffix:suffix] && ![host isEqual:[suffix substringFromIndex:1]]) continue;
        } else if (![host isEqual:allowed]) continue;
        NSString *path = u.percentEncodedPath.length ? u.percentEncodedPath : @"/";
        NSString *prefix = r.percentEncodedPath.length ? r.percentEncodedPath : @"/";
        if ([prefix hasSuffix:@"/"] ? ![path hasPrefix:prefix] : ![path isEqual:prefix]) continue;
        return YES;
    }
    return NO;
}

@interface LyraWindow : NSWindow
@end
@implementation LyraWindow
- (BOOL)canBecomeKeyWindow { return YES; }
- (BOOL)canBecomeMainWindow { return YES; }
@end

@interface Page : NSObject <NSWindowDelegate, WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler>
@property(nonatomic, copy) NSString *label;
@property(nonatomic, strong) NSWindow *window;
@property(nonatomic, strong) WKWebView *web;
@property(nonatomic, copy) NSString *provisionalURL;
@end
static NSMutableDictionary<NSString *, Page *> *pages;

@implementation Page
- (BOOL)allows:(NSURL *)url main:(BOOL)main {
    return matches(url, frames[self.label]) && (!main || !mainFrames[self.label] || matches(url, mainFrames[self.label]));
}
- (BOOL)windowShouldClose:(NSWindow *)sender { emit(@"close", self.label, @"", nil); return NO; }
- (void)windowDidMove:(NSNotification *)n { emit(@"moved", self.label, @"", nil); }
- (void)windowDidResize:(NSNotification *)n { emit(@"moved", self.label, @"", nil); }
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)m {
    NSURL *url = m.frameInfo.request.URL;
    if (m.webView == self.web && m.frameInfo.isMainFrame && [m.body isKindOfClass:NSString.class] && [self allows:url main:YES])
        emit(@"message", self.label, url.absoluteString, m.body);
}
- (void)webView:(WKWebView *)web decidePolicyForNavigationAction:(WKNavigationAction *)action
 decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    NSURL *url = action.request.URL;
    if (!action.targetFrame) {
        emit(@"external", self.label, @"", url.absoluteString);
        decide(WKNavigationActionPolicyCancel);
    } else if (![self allows:url main:action.targetFrame.isMainFrame]) {
        if (action.targetFrame.isMainFrame) emit(@"external", self.label, @"", url.absoluteString);
        decide(WKNavigationActionPolicyCancel);
    } else if (@available(macOS 11.3, *)) {
        decide(action.shouldPerformDownload ? WKNavigationActionPolicyCancel : WKNavigationActionPolicyAllow);
    } else decide(WKNavigationActionPolicyAllow);
}
- (void)webView:(WKWebView *)web decidePolicyForNavigationResponse:(WKNavigationResponse *)response
 decisionHandler:(void (^)(WKNavigationResponsePolicy))decide {
    NSURL *url = response.response.URL;
    if (![self allows:url main:response.isForMainFrame]) {
        if (response.isForMainFrame) emit(@"external", self.label, @"", url.absoluteString);
        decide(WKNavigationResponsePolicyCancel);
        return;
    }
    NSString *disposition = nil;
    if ([response.response isKindOfClass:NSHTTPURLResponse.class])
        disposition = [(NSHTTPURLResponse *)response.response valueForHTTPHeaderField:@"Content-Disposition"];
    NSString *kind = [[disposition componentsSeparatedByString:@";"] firstObject];
    BOOL attachment = [[kind stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].lowercaseString isEqual:@"attachment"];
    decide(response.canShowMIMEType && !attachment ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
}
- (void)webView:(WKWebView *)web didStartProvisionalNavigation:(WKNavigation *)nav {
    self.provisionalURL = web.URL.absoluteString;
    emit(@"load", self.label, @"started", self.provisionalURL);
}
- (void)webView:(WKWebView *)web didReceiveServerRedirectForProvisionalNavigation:(WKNavigation *)nav {
    self.provisionalURL = web.URL.absoluteString;
}
- (void)webView:(WKWebView *)web didFinishNavigation:(WKNavigation *)nav {
    emit(@"load", self.label, @"finished", web.URL.absoluteString);
}
- (void)webView:(WKWebView *)web didFailNavigation:(WKNavigation *)nav withError:(NSError *)error {
    if ([error.domain isEqual:NSURLErrorDomain] && error.code == NSURLErrorCancelled) return;
    NSURL *url = error.userInfo[NSURLErrorFailingURLErrorKey];
    emit(@"load", self.label, @"failed", [url isKindOfClass:NSURL.class] ? url.absoluteString : self.provisionalURL ?: web.URL.absoluteString);
}
- (void)webView:(WKWebView *)web didFailProvisionalNavigation:(WKNavigation *)nav withError:(NSError *)error {
    [self webView:web didFailNavigation:nav withError:error];
}
- (void)webViewWebContentProcessDidTerminate:(WKWebView *)web { emit(@"load", self.label, @"failed", web.URL.absoluteString); }
- (WKWebView *)webView:(WKWebView *)web createWebViewWithConfiguration:(WKWebViewConfiguration *)config
 forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features {
    emit(@"external", self.label, @"", action.request.URL.absoluteString);
    return nil;
}
- (void)webView:(WKWebView *)web requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
 initiatedByFrame:(WKFrameInfo *)frame type:(WKMediaCaptureType)type decisionHandler:(void (^)(WKPermissionDecision))decide API_AVAILABLE(macos(12.0)) {
    decide(WKPermissionDecisionDeny);
}
- (void)webView:(WKWebView *)web requestDeviceOrientationAndMotionPermissionForOrigin:(WKSecurityOrigin *)origin
 initiatedByFrame:(WKFrameInfo *)frame decisionHandler:(void (^)(WKPermissionDecision))decide API_AVAILABLE(macos(12.0)) {
    decide(WKPermissionDecisionDeny);
}
- (void)webView:(WKWebView *)web requestGeolocationPermissionForOrigin:(WKSecurityOrigin *)origin
 initiatedByFrame:(WKFrameInfo *)frame decisionHandler:(void (^)(WKPermissionDecision))decide API_AVAILABLE(macos(27.0)) {
    decide(WKPermissionDecisionDeny);
}
// Older WebKit uses the default denial unless a UI delegate opts into its private permission callbacks.
@end

@interface Desktop : NSObject <NSApplicationDelegate, WKURLSchemeHandler, UNUserNotificationCenterDelegate>
@property(nonatomic, strong) NSStatusItem *tray;
@property(nonatomic, strong) NSMenu *trayMenu;
@property(nonatomic, copy) NSString *lastTheme;
@end
static Desktop *desktop;

@implementation Desktop
- (void)webView:(WKWebView *)web startURLSchemeTask:(id<WKURLSchemeTask>)task {
    NSURL *url = task.request.URL;
    NSURLComponents *c = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO];
    NSString *path = c.path.length > 1 ? [c.path substringFromIndex:1] : @"";
    NSData *data = localURL(c) && assetPath(path) && [task.request.HTTPMethod isEqual:@"GET"] ? assets[path] : nil;
    if (!data) {
        [task didFailWithError:[NSError errorWithDomain:NSURLErrorDomain code:NSURLErrorResourceUnavailable
            userInfo:url ? @{NSURLErrorFailingURLErrorKey: url} : nil]];
        return;
    }
    NSDictionary *types = @{@"html": @"text/html; charset=utf-8", @"css": @"text/css; charset=utf-8",
        @"js": @"text/javascript; charset=utf-8", @"json": @"application/json", @"png": @"image/png",
        @"svg": @"image/svg+xml", @"jpg": @"image/jpeg", @"jpeg": @"image/jpeg", @"webm": @"video/webm",
        @"mp4": @"video/mp4", @"ico": @"image/x-icon", @"woff2": @"font/woff2"};
    NSString *mime = types[path.pathExtension.lowercaseString] ?: @"application/octet-stream";
    NSHTTPURLResponse *response = [[NSHTTPURLResponse alloc] initWithURL:url statusCode:200 HTTPVersion:@"HTTP/1.1"
        headerFields:@{@"Content-Type": mime, @"Content-Length": [@(data.length) stringValue],
            @"Content-Security-Policy": CSP, @"X-Content-Type-Options": @"nosniff"}];
    [task didReceiveResponse:response];
    [task didReceiveData:data];
    [task didFinish];
}
- (void)webView:(WKWebView *)web stopURLSchemeTask:(id<WKURLSchemeTask>)task { /* Served synchronously. */ }
- (void)application:(NSApplication *)app openURLs:(NSArray<NSURL *> *)urls {
    for (NSURL *url in urls) emitLink(url.absoluteString);
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    emit(@"launch", @"", @"", nil);
    return NO;
}
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)app {
    emit(@"quit", @"", @"", nil);
    return NSTerminateCancel;
}
- (void)menuItem:(NSMenuItem *)item { emit(@"menu", item.representedObject, @"", nil); }
- (void)trayClick:(NSStatusBarButton *)button {
    if (NSApp.currentEvent.type == NSEventTypeRightMouseUp) {
        [self.trayMenu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0, NSHeight(button.bounds)) inView:button];
    } else emit(@"menu", @"tray", @"", nil);
}
- (void)observeValueForKeyPath:(NSString *)key ofObject:(id)object change:(NSDictionary *)change context:(void *)context {
    NSString *current = theme();
    if (![current isEqual:self.lastTheme]) {
        self.lastTheme = current;
        emit(@"theme", @"", current, nil);
    }
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center willPresentNotification:(UNNotification *)notification
 withCompletionHandler:(void (^)(UNNotificationPresentationOptions))complete {
    if (@available(macOS 11.0, *)) complete(UNNotificationPresentationOptionBanner);
    else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        complete(UNNotificationPresentationOptionAlert);
#pragma clang diagnostic pop
    }
}
@end

static void wakePerformed(void *info) { if (atomic_load(&wakePending)) interruptPump(); }
void lyra_host_wake(void) {
    atomic_store(&wakePending, true);
    dispatch_once(&wakeOnce, ^{
        CFRunLoopSourceContext c = {.perform = wakePerformed};
        wakeSource = CFRunLoopSourceCreate(NULL, 0, &c);
        CFRunLoopAddSource(CFRunLoopGetMain(), wakeSource, kCFRunLoopCommonModes);
    });
    CFRunLoopSourceSignal(wakeSource);
    CFRunLoopWakeUp(CFRunLoopGetMain());
}

static CFDataRef receiveLaunch(CFMessagePortRef port, SInt32 id, CFDataRef data, void *info) {
    if (id != 1 || !data || CFDataGetLength(data) > 1024 * 1024 || exited) return NULL;
    NSString *args = text(CFDataGetBytePtr(data), CFDataGetLength(data));
    if (!args) return NULL;
    emit(@"launch", @"", @"", args);
    argsLinks(args);
    const UInt8 ack = 1;
    return CFDataCreate(NULL, &ack, 1);
}

int32_t lyra_host_init(const uint8_t *d, size_t dn, const uint8_t *a, size_t an) {
    @autoreleasepool {
        if (!NSThread.isMainThread || desktop || an > 1024 * 1024) return LYRA_FAILED;
        NSString *dir = text(d, dn), *args = text(a, an);
        if (!dir.length || !eventField(dir) || !args ||
            ![NSFileManager.defaultManager createDirectoryAtPath:dir withIntermediateDirectories:YES
                attributes:@{NSFilePosixPermissions: @0700} error:nil]) return LYRA_FAILED;
        NSString *path = [dir stringByAppendingPathComponent:@"host-mac.lock"];
        instanceLock = open(path.fileSystemRepresentation, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0600);
        struct stat st;
        if (instanceLock < 0) return LYRA_FAILED;
        if (fstat(instanceLock, &st) || !S_ISREG(st.st_mode) || st.st_uid != getuid() || (st.st_mode & 0077)) {
            close(instanceLock);
            instanceLock = -1;
            return LYRA_FAILED;
        }
        NSString *name = [NSString stringWithFormat:@"%@.%u.%llx.%llx", AppID, getuid(),
            (unsigned long long)st.st_dev, (unsigned long long)st.st_ino];
        BOOL restart = [NSProcessInfo.processInfo.arguments.lastObject isEqual:@"--lyra-native-restart"];
        if (flock(instanceLock, LOCK_EX | (restart ? 0 : LOCK_NB)) != 0) {
            int failure = errno;
            close(instanceLock);
            instanceLock = -1;
            if (failure != EWOULDBLOCK) return LYRA_FAILED;
            // A concurrent first launch may still be publishing its port. Never start a second host.
            CFMessagePortRef remote = NULL;
            for (int i = 0; i < 100 && !remote; ++i) {
                remote = CFMessagePortCreateRemote(NULL, (__bridge CFStringRef)name);
                if (!remote) usleep(20000);
            }
            if (!remote) return LYRA_FAILED;
            CFDataRef answer = NULL;
            NSData *data = [args dataUsingEncoding:NSUTF8StringEncoding];
            SInt32 result = CFMessagePortSendRequest(remote, 1, (__bridge CFDataRef)data, 2, 2, kCFRunLoopDefaultMode, &answer);
            BOOL ok = result == kCFMessagePortSuccess && answer && CFDataGetLength(answer) == 1 && CFDataGetBytePtr(answer)[0] == 1;
            if (answer) CFRelease(answer);
            CFRelease(remote);
            return ok ? LYRA_SECOND_INSTANCE : LYRA_FAILED;
        }
        instancePort = CFMessagePortCreateLocal(NULL, (__bridge CFStringRef)name, receiveLaunch, NULL, NULL);
        if (!instancePort) { close(instanceLock); instanceLock = -1; return LYRA_FAILED; }
        instanceSource = CFMessagePortCreateRunLoopSource(NULL, instancePort, 0);
        CFRunLoopAddSource(CFRunLoopGetMain(), instanceSource, kCFRunLoopCommonModes);
        events = [NSMutableArray new]; assets = [NSMutableDictionary new]; scripts = [NSMutableDictionary new];
        frames = [NSMutableDictionary new]; mainFrames = [NSMutableDictionary new]; pages = [NSMutableDictionary new];
        desktop = [Desktop new];
        [NSApplication sharedApplication];
#if defined(LYRA_HOST_TEST)
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
#else
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
#endif
        NSApp.delegate = desktop;
        desktop.lastTheme = theme();
        [NSApp addObserver:desktop forKeyPath:@"effectiveAppearance" options:0 context:NULL];
        [NSApp finishLaunching];
        if (!restart) argsLinks(args);
        return LYRA_OK;
    }
}

uint64_t lyra_host_pump(uint32_t ms, uint8_t *out, size_t cap) {
    @autoreleasepool {
        if (exited || !desktop) return 0;
        // Drain events already queued before honoring a wake: a worker's wake remains pending.
        NSDate *deadline = ms == UINT32_MAX ? NSDate.distantFuture : [NSDate dateWithTimeIntervalSinceNow:ms / 1000.0];
        BOOL first = YES;
        while (!exited && !events.count && !atomic_exchange(&wakePending, false) &&
               (first || deadline.timeIntervalSinceNow > 0)) {
            first = NO;
            @autoreleasepool {
                pumping = YES;
                NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:deadline inMode:NSDefaultRunLoopMode dequeue:YES];
                pumping = NO;
                if (event.type == NSEventTypeApplicationDefined && event.subtype == PumpEvent) posted = NO;
                else if (event) [NSApp sendEvent:event];
                if (!event) break;
            }
        }
        NSData *oldest = events.firstObject;
        uint64_t n = copyValue(oldest, out, cap);
        if (n && n <= cap && out) [events removeObjectAtIndex:0];
        return n;
    }
}

static NSRect fromAppKit(NSRect r) {
    // Logical coordinates measured from the primary screen's top left, even for secondary screens.
    r.origin.y = NSMaxY(NSScreen.screens.firstObject.frame) - NSMaxY(r);
    return r;
}
static NSString *formatRect(NSRect r) {
    r = fromAppKit(r);
    return [NSString stringWithFormat:@"%g %g %g %g", r.origin.x, r.origin.y, r.size.width, r.size.height];
}
static BOOL number(NSString *s, double *value) {
    if (!s.length) return NO;
    NSScanner *scan = [NSScanner scannerWithString:s];
    return [scan scanDouble:value] && scan.isAtEnd && isfinite(*value);
}
static NSDictionary<NSString *, NSString *> *fields(NSString *payload) {
    NSMutableDictionary *result = [NSMutableDictionary new];
    for (NSString *line in lines(payload)) {
        NSRange sep = [line rangeOfString:@"="];
        if (sep.location != NSNotFound) result[[line substringToIndex:sep.location]] = [line substringFromIndex:sep.location + 1];
    }
    return result;
}
static BOOL setting(NSDictionary *options, NSString *key, BOOL fallback) {
    return options[key] ? [options[key] isEqual:@"1"] : fallback;
}
static BOOL geometry(double x, double y, double w, double h) {
    return fabs(x) <= 65536 && fabs(y) <= 65536 && w >= 1 && h >= 1 && w <= 8192 && h <= 8192;
}
static void focus(NSWindow *w) {
    if (w.miniaturized) [w deminiaturize:nil];
    [w makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
}
static int32_t openPage(NSString *label, NSString *payload) {
    if (!label.length || pages[label]) return LYRA_FAILED;
    NSDictionary *o = fields(payload);
    NSURL *url = o[@"url"] ? [NSURL URLWithString:o[@"url"]] : nil;
    if (!url.scheme.length) return LYRA_FAILED;
    double x = 0, y = 0, w = 960, h = 640, mw = 1, mh = 1;
    if ((o[@"x"] && !number(o[@"x"], &x)) || (o[@"y"] && !number(o[@"y"], &y)) ||
        (o[@"width"] && !number(o[@"width"], &w)) || (o[@"height"] && !number(o[@"height"], &h)) ||
        (o[@"min_width"] && !number(o[@"min_width"], &mw)) || (o[@"min_height"] && !number(o[@"min_height"], &mh)) ||
        !geometry(x, y, w, h) || !geometry(0, 0, mw, mh)) return LYRA_FAILED;
    WKWebViewConfiguration *config = [WKWebViewConfiguration new];
#if defined(LYRA_HOST_TEST)
    config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
#else
    config.websiteDataStore = WKWebsiteDataStore.defaultDataStore;
#endif
    config.mediaTypesRequiringUserActionForPlayback = WKAudiovisualMediaTypeNone;
    config.preferences.javaScriptCanOpenWindowsAutomatically = YES;
    [config setURLSchemeHandler:desktop forURLScheme:@"lyra"];
    NSString *script = scripts[label];
    if (script.length) [config.userContentController addUserScript:[[WKUserScript alloc] initWithSource:script
        injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES]];
    Page *page = [Page new];
    page.label = label;
    [config.userContentController addScriptMessageHandler:page name:@"lyra"];

    NSWindowStyleMask style = setting(o, @"decorations", YES) ?
        NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable : NSWindowStyleMaskBorderless;
    if (setting(o, @"resizable", YES)) style |= NSWindowStyleMaskResizable;
    NSWindow *window = [[LyraWindow alloc] initWithContentRect:NSMakeRect(0, 0, w, h) styleMask:style backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.title = o[@"title"] ?: @"Lyra";
    window.contentMinSize = NSMakeSize(mw, mh);
    if (setting(o, @"on_top", NO)) window.level = NSFloatingWindowLevel;
    if (o[@"x"] && o[@"y"]) [window setFrame:fromAppKit(NSMakeRect(x, y, window.frame.size.width, window.frame.size.height)) display:NO];
    else [window center];
    WKWebView *web = [[WKWebView alloc] initWithFrame:window.contentView.bounds configuration:config];
    web.customUserAgent = o[@"user_agent"] ?: (localURL([NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO]) ? nil : Safari);
    if (@available(macOS 13.3, *)) web.inspectable = setting(o, @"devtools", NO);
    web.allowsBackForwardNavigationGestures = YES;
    web.navigationDelegate = page;
    web.UIDelegate = page;
    page.web = web;
    page.window = window;
    window.contentView = web;
    window.delegate = page;
    pages[label] = page;
    [scripts removeObjectForKey:label];
    if (setting(o, @"maximized", NO) && window.zoomable && !window.zoomed) [window zoom:nil];
    if (setting(o, @"minimized", NO)) { [window orderFront:nil]; [window miniaturize:nil]; }
    else if (setting(o, @"visible", YES)) [window makeKeyAndOrderFront:nil];
    [web loadRequest:[NSURLRequest requestWithURL:url]];
    return LYRA_OK;
}
static void closePage(Page *page) {
    page.window.delegate = nil;
    [page.web.configuration.userContentController removeScriptMessageHandlerForName:@"lyra"];
    page.web.navigationDelegate = nil;
    page.web.UIDelegate = nil;
    [page.web stopLoading];
    [page.window close];
    [pages removeObjectForKey:page.label];
}
static void noArg(id obj, const char *name) {
    SEL sel = sel_registerName(name);
    if ([obj respondsToSelector:sel]) ((void (*)(id, SEL))objc_msgSend)(obj, sel);
}

// Carbon uses physical ANSI key codes. These are not media keys; WebKit owns those.
typedef struct { UInt32 modifiers, code; } Accelerator;
static BOOL accelerator(NSString *input, Accelerator *a, NSString **menuEquivalent) {
    NSArray *parts = [input.lowercaseString componentsSeparatedByString:@"+"];
    NSDictionary *mods = @{@"commandorcontrol": @(cmdKey), @"cmdorctrl": @(cmdKey), @"command": @(cmdKey), @"cmd": @(cmdKey),
        @"super": @(cmdKey), @"meta": @(cmdKey), @"win": @(cmdKey), @"control": @(controlKey), @"ctrl": @(controlKey),
        @"shift": @(shiftKey), @"alt": @(optionKey), @"option": @(optionKey)};
    a->modifiers = 0;
    for (NSUInteger i = 0; i + 1 < parts.count; i++) {
        NSNumber *mod = mods[[parts[i] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet]];
        if (!mod || (a->modifiers & mod.unsignedIntValue)) return NO;
        a->modifiers |= mod.unsignedIntValue;
    }
    NSString *key = [parts.lastObject stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
    NSDictionary *codes = @{
        @"a": @0, @"s": @1, @"d": @2, @"f": @3, @"h": @4, @"g": @5, @"z": @6, @"x": @7, @"c": @8, @"v": @9,
        @"b": @11, @"q": @12, @"w": @13, @"e": @14, @"r": @15, @"y": @16, @"t": @17, @"1": @18, @"2": @19, @"3": @20,
        @"4": @21, @"6": @22, @"5": @23, @"=": @24, @"9": @25, @"7": @26, @"-": @27, @"8": @28, @"0": @29,
        @"]": @30, @"o": @31, @"u": @32, @"[": @33, @"i": @34, @"p": @35, @"j": @38, @"'": @39, @"k": @40,
        @";": @41, @"\\": @42, @",": @43, @"/": @44, @"n": @45, @"m": @46, @".": @47, @"`": @50,
        @"enter": @(kVK_Return), @"return": @(kVK_Return), @"backspace": @(kVK_Delete), @"delete": @(kVK_ForwardDelete),
        @"tab": @(kVK_Tab), @"space": @(kVK_Space), @"esc": @(kVK_Escape), @"escape": @(kVK_Escape),
        @"up": @(kVK_UpArrow), @"down": @(kVK_DownArrow), @"left": @(kVK_LeftArrow), @"right": @(kVK_RightArrow),
        @"home": @(kVK_Home), @"end": @(kVK_End), @"pageup": @(kVK_PageUp), @"pagedown": @(kVK_PageDown), @"insert": @(kVK_Help),
        @"f1": @122, @"f2": @120, @"f3": @99, @"f4": @118, @"f5": @96, @"f6": @97, @"f7": @98, @"f8": @100,
        @"f9": @101, @"f10": @109, @"f11": @103, @"f12": @111, @"f13": @105, @"f14": @107, @"f15": @113, @"f16": @106,
        @"f17": @64, @"f18": @79, @"f19": @80, @"f20": @90,
        @"num0": @82, @"num1": @83, @"num2": @84, @"num3": @85, @"num4": @86, @"num5": @87, @"num6": @88, @"num7": @89,
        @"num8": @91, @"num9": @92, @"numadd": @69, @"numsub": @78, @"numdec": @65, @"nummult": @67, @"numdiv": @75};
    if ([key isEqual:@"plus"] || [key isEqual:@"equal"]) { key = @"="; a->modifiers |= shiftKey; }
    NSNumber *code = codes[key];
    if (!code) return NO;
    a->code = code.unsignedIntValue;
    if (menuEquivalent) *menuEquivalent = key;
    return YES;
}
static NSString *menuKey(Accelerator a, NSString *key) {
    NSDictionary *special = @{@(kVK_Return): @"\r", @(kVK_Tab): @"\t", @(kVK_Space): @" ", @(kVK_Escape): @"\033",
        @(kVK_Delete): @"\177", @(kVK_ForwardDelete): @"\uf728", @(kVK_UpArrow): @"\uf700", @(kVK_DownArrow): @"\uf701",
        @(kVK_LeftArrow): @"\uf702", @(kVK_RightArrow): @"\uf703", @(kVK_Home): @"\uf729", @(kVK_End): @"\uf72b",
        @(kVK_PageUp): @"\uf72c", @(kVK_PageDown): @"\uf72d", @(kVK_ANSI_Equal): @"="};
    NSString *s = special[@(a.code)] ?: key;
    if ([s hasPrefix:@"f"] && s.length > 1) {
        unichar f = NSF1FunctionKey + [[s substringFromIndex:1] intValue] - 1;
        return [NSString stringWithCharacters:&f length:1];
    }
    return s.length == 1 ? s : @"";
}
static NSMutableDictionary<NSNumber *, NSString *> *hotIDs;
static NSMutableDictionary<NSNumber *, NSValue *> *hotRefs;
static UInt32 nextHotID;
static EventHandlerRef hotHandler;
static const OSType HotSignature = 0x4c797261; // Lyra
static OSStatus hotKey(EventHandlerCallRef next, EventRef event, void *data) {
    EventHotKeyID id;
    if (GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, NULL, sizeof id, NULL, &id) != noErr ||
        id.signature != HotSignature || !hotIDs[@(id.id)]) return eventNotHandledErr;
    emit(@"shortcut", hotIDs[@(id.id)], @"", nil);
    return noErr;
}
static void clearShortcuts(void) {
    for (NSValue *ref in hotRefs.allValues) UnregisterEventHotKey(ref.pointerValue);
    [hotIDs removeAllObjects];
    [hotRefs removeAllObjects];
}
static int32_t shortcut(NSString *label, NSString *payload) {
    Accelerator a;
    if (!label.length || !accelerator(payload, &a, NULL) || [hotIDs.allValues containsObject:label]) return LYRA_FAILED;
    if (!hotHandler) {
        EventTypeSpec spec = {kEventClassKeyboard, kEventHotKeyPressed};
        if (InstallEventHandler(GetApplicationEventTarget(), hotKey, 1, &spec, NULL, &hotHandler) != noErr) return LYRA_FAILED;
        hotIDs = [NSMutableDictionary new]; hotRefs = [NSMutableDictionary new];
    }
    EventHotKeyID id = {HotSignature, ++nextHotID};
    EventHotKeyRef ref = NULL;
    if (RegisterEventHotKey(a.code, a.modifiers, id, GetApplicationEventTarget(), kEventHotKeyExclusive, &ref) != noErr) return LYRA_FAILED;
    hotIDs[@(id.id)] = label;
    hotRefs[@(id.id)] = [NSValue valueWithPointer:ref];
    return LYRA_OK;
}

static NSMenu *newMenu(NSString *title) {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:title];
    menu.autoenablesItems = NO;
    return menu;
}
static NSMenuItem *actionItem(NSString *id, NSString *title) {
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title action:@selector(menuItem:) keyEquivalent:@""];
    item.target = desktop;
    item.representedObject = id;
    return item;
}
static int32_t tray(NSString *payload) {
    NSArray *rows = lines(payload);
    NSString *style = rows.firstObject;
    if (![@[@"style=0", @"style=1", @"style=2"] containsObject:style]) return LYRA_FAILED;
    NSMenu *menu = newMenu(@"Lyra");
    for (NSUInteger i = 1; i < rows.count; i++) {
        NSString *row = rows[i];
        if (!row.length) continue;
        if ([row isEqual:@"-"]) { [menu addItem:NSMenuItem.separatorItem]; continue; }
        NSArray<NSString *> *p = [row componentsSeparatedByString:@"\t"];
        if (p.count != 3 || !p[0].length || !eventField(p[0]) || ![@[@"0", @"1"] containsObject:p[2]]) return LYRA_FAILED;
        NSMenuItem *item = actionItem(p[0], p[1]);
        item.enabled = [p[2] isEqual:@"1"];
        [menu addItem:item];
    }
    if (!desktop.tray) {
        desktop.tray = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
        NSStatusBarButton *button = desktop.tray.button;
        button.target = desktop;
        button.action = @selector(trayClick:);
        button.toolTip = @"Lyra";
        [button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
        // macOS tints the glyph itself, so all three styles look the same here.
        NSBitmapImageRep *pixels = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:LYRA_TRAY_SIZE pixelsHigh:LYRA_TRAY_SIZE
            bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace
            bitmapFormat:NSBitmapFormatAlphaNonpremultiplied bytesPerRow:LYRA_TRAY_SIZE * 4 bitsPerPixel:32];
        lyra_tray_pixels(0, pixels.bitmapData);
        NSImage *image = [[NSImage alloc] initWithSize:NSMakeSize(18, 18)];
        [image addRepresentation:pixels];
        image.template = YES;
        button.image = image;
    }
    desktop.trayMenu = menu;
    return LYRA_OK;
}
static int32_t appMenu(NSString *payload) {
    NSMenu *root = newMenu(@""), *submenu = nil, *services = nil;
    NSDictionary *roles = @{
        @"about": @[@"About Lyra", @"orderFrontStandardAboutPanel:", @""], @"hide": @[@"Hide Lyra", @"hide:", @"h"],
        @"hideothers": @[@"Hide Others", @"hideOtherApplications:", @"h"], @"showall": @[@"Show All", @"unhideAllApplications:", @""],
        @"quit": @[@"Quit Lyra", @"terminate:", @"q"], @"undo": @[@"Undo", @"undo:", @"z"],
        @"redo": @[@"Redo", @"redo:", @"z"], @"cut": @[@"Cut", @"cut:", @"x"],
        @"copy": @[@"Copy", @"copy:", @"c"], @"paste": @[@"Paste", @"paste:", @"v"],
        @"selectall": @[@"Select All", @"selectAll:", @"a"], @"minimize": @[@"Minimize", @"performMiniaturize:", @"m"],
        @"close": @[@"Close Window", @"performClose:", @"w"], @"zoom": @[@"Zoom", @"performZoom:", @""],
        @"fullscreen": @[@"Toggle Full Screen", @"toggleFullScreen:", @"f"]};
    for (NSString *row in lines(payload)) {
        if (!row.length) continue;
        NSArray<NSString *> *p = [row componentsSeparatedByString:@"\t"];
        if (p.count == 2 && [p[0] isEqual:@"menu"]) {
            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:p[1] action:nil keyEquivalent:@""];
            submenu = newMenu(p[1]);
            submenu.autoenablesItems = YES;
            item.submenu = submenu;
            [root addItem:item];
        } else if (!submenu) return LYRA_FAILED;
        else if ([row isEqual:@"-"]) [submenu addItem:NSMenuItem.separatorItem];
        else if (p.count == 2 && [p[0] isEqual:@"role"]) {
            NSString *role = [[p[1].lowercaseString stringByReplacingOccurrencesOfString:@"_" withString:@""] stringByReplacingOccurrencesOfString:@"-" withString:@""];
            if ([role isEqual:@"separator"]) [submenu addItem:NSMenuItem.separatorItem];
            else if ([role isEqual:@"services"]) {
                services = newMenu(@"Services");
                NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:@"Services" action:nil keyEquivalent:@""];
                item.submenu = services;
                [submenu addItem:item];
            } else {
                NSArray<NSString *> *spec = roles[role];
                if (!spec) return LYRA_FAILED;
                NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:spec[0] action:NSSelectorFromString(spec[1]) keyEquivalent:spec[2]];
                if ([role isEqual:@"hideothers"]) item.keyEquivalentModifierMask = NSEventModifierFlagCommand | NSEventModifierFlagOption;
                if ([role isEqual:@"redo"]) item.keyEquivalentModifierMask = NSEventModifierFlagCommand | NSEventModifierFlagShift;
                if ([role isEqual:@"fullscreen"]) item.keyEquivalentModifierMask = NSEventModifierFlagCommand | NSEventModifierFlagControl;
                [submenu addItem:item];
            }
        } else if (p.count == 3 && p[0].length && eventField(p[0])) {
            NSMenuItem *item = actionItem(p[0], p[1]);
            if (p[2].length) {
                Accelerator a;
                NSString *key;
                if (!accelerator(p[2], &a, &key) || !(item.keyEquivalent = menuKey(a, key)).length) return LYRA_FAILED;
                item.keyEquivalentModifierMask = ((a.modifiers & cmdKey) ? NSEventModifierFlagCommand : 0) |
                    ((a.modifiers & controlKey) ? NSEventModifierFlagControl : 0) |
                    ((a.modifiers & shiftKey) ? NSEventModifierFlagShift : 0) |
                    ((a.modifiers & optionKey) ? NSEventModifierFlagOption : 0);
            }
            [submenu addItem:item];
        } else return LYRA_FAILED;
    }
    NSApp.mainMenu = root;
    NSApp.servicesMenu = services;
    return LYRA_OK;
}

static NSDictionary *secretQuery(NSString *name) {
    return @{(__bridge NSString *)kSecClass: (__bridge NSString *)kSecClassGenericPassword,
        (__bridge NSString *)kSecAttrService: AppID, (__bridge NSString *)kSecAttrAccount: name};
}
static int32_t setSecret(NSString *name, NSData *value) {
    if (!name.length) return LYRA_FAILED;
    NSDictionary *query = secretQuery(name);
    OSStatus status;
    if (!value.length) status = SecItemDelete((__bridge CFDictionaryRef)query);
    else {
        NSDictionary *attrs = @{(__bridge NSString *)kSecValueData: value};
        status = SecItemUpdate((__bridge CFDictionaryRef)query, (__bridge CFDictionaryRef)attrs);
        if (status == errSecItemNotFound) {
            NSMutableDictionary *item = [query mutableCopy];
            [item addEntriesFromDictionary:attrs];
            status = SecItemAdd((__bridge CFDictionaryRef)item, NULL);
        }
    }
    return status == errSecSuccess || (!value.length && status == errSecItemNotFound) ? LYRA_OK : LYRA_FAILED;
}
static NSData *getSecret(NSString *name) {
    if (!name.length) return nil;
    NSMutableDictionary *query = [secretQuery(name) mutableCopy];
    query[(__bridge NSString *)kSecReturnData] = @YES;
    CFTypeRef value = NULL;
    return SecItemCopyMatching((__bridge CFDictionaryRef)query, &value) == errSecSuccess ? CFBridgingRelease(value) : nil;
}
static int32_t autostart(NSString *payload) {
    if (!bundled()) return LYRA_UNSUPPORTED;
    if (@available(macOS 13.0, *)) {
        SMAppService *service = SMAppService.mainAppService;
        SMAppServiceStatus status = service.status;
        if ([payload isEqual:@"1"]) {
            if (status == SMAppServiceStatusEnabled || status == SMAppServiceStatusRequiresApproval) return LYRA_OK;
            return [service registerAndReturnError:NULL] ? LYRA_OK : LYRA_FAILED;
        }
        if ([payload isEqual:@"0"]) {
            if (status == SMAppServiceStatusNotRegistered || status == SMAppServiceStatusNotFound) return LYRA_OK;
            return [service unregisterAndReturnError:NULL] ? LYRA_OK : LYRA_FAILED;
        }
        return LYRA_FAILED;
    }
    return LYRA_UNSUPPORTED;
}
static int32_t notify(NSString *payload) {
    if (!bundled()) return LYRA_UNSUPPORTED;
    NSRange sep = [payload rangeOfString:@"\n"];
    if (sep.location == NSNotFound) return LYRA_FAILED;
    UNMutableNotificationContent *content = [UNMutableNotificationContent new];
    content.title = [payload substringToIndex:sep.location];
    content.body = [payload substringFromIndex:sep.location + 1];
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    center.delegate = desktop;
    [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert completionHandler:^(BOOL granted, NSError *error) {
        if (granted) [center addNotificationRequest:[UNNotificationRequest requestWithIdentifier:NSUUID.UUID.UUIDString
            content:content trigger:nil] withCompletionHandler:nil];
    }];
    return LYRA_OK;
}
static int32_t pick(NSString *id, NSString *ext) {
    if (!id.length || !ext.length || [ext rangeOfCharacterFromSet:NSCharacterSet.alphanumericCharacterSet.invertedSet].location != NSNotFound)
        return LYRA_FAILED;
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.canChooseDirectories = NO;
    panel.allowsMultipleSelection = NO;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    panel.allowedFileTypes = @[ext]; // Avoid another link dependency for a single extension.
#pragma clang diagnostic pop
    [panel beginWithCompletionHandler:^(NSModalResponse result) {
        if (result == NSModalResponseOK && panel.URL.isFileURL) emit(@"file", id, @"", panel.URL.path);
    }];
    return LYRA_OK;
}
static void shutdownHost(void) {
    exited = YES;
    [NSApp removeObserver:desktop forKeyPath:@"effectiveAppearance"];
    clearShortcuts();
    if (hotHandler) { RemoveEventHandler(hotHandler); hotHandler = NULL; }
    if (desktop.tray) [NSStatusBar.systemStatusBar removeStatusItem:desktop.tray];
    for (Page *page in pages.allValues) closePage(page);
    [events removeAllObjects];
    CFRunLoopRemoveSource(CFRunLoopGetMain(), instanceSource, kCFRunLoopCommonModes);
    CFRelease(instanceSource);
    CFMessagePortInvalidate(instancePort);
    CFRelease(instancePort);
    // Keep the lock until process exit, including during restart teardown.
}
static int32_t restartHost(void) {
    NSString *exe = executable();
    if (!exe.length) return LYRA_FAILED;
    char *argv[] = {(char *)exe.fileSystemRepresentation, "--lyra-native-restart", NULL};
    extern char **environ;
    pid_t pid;
    if (posix_spawn(&pid, argv[0], NULL, NULL, argv, environ)) return LYRA_FAILED;
    shutdownHost();
    return LYRA_OK;
}

int32_t lyra_host_call(const uint8_t *o, size_t on, const uint8_t *t, size_t tn, const uint8_t *p, size_t pn) {
    @autoreleasepool {
        if (!desktop || exited) return LYRA_FAILED;
        NSString *op = text(o, on), *target = text(t, tn);
        if (!op || !eventField(target)) return LYRA_FAILED;
        if ([op isEqual:@"asset"]) {
            if (!assetPath(target)) return LYRA_FAILED;
            assets[target] = [NSData dataWithBytes:p length:pn];
            return LYRA_OK;
        }
        if ([op isEqual:@"secret"]) return setSecret(target, [NSData dataWithBytes:p length:pn]);
        NSString *payload = text(p, pn);
        if (!payload) return LYRA_FAILED;
        if ([op isEqual:@"script"]) {
            if (!target.length) return LYRA_FAILED;
            scripts[target] = payload;
            return LYRA_OK;
        }
        if ([op isEqual:@"frames"] || [op isEqual:@"main_frames"]) {
            if (!target.length) return LYRA_FAILED;
            NSMutableArray *rules = [NSMutableArray new];
            for (NSString *line in lines(payload)) {
                if (!line.length) continue;
                NSURLComponents *rule = urlRule(line);
                if (!rule) return LYRA_FAILED;
                [rules addObject:rule];
            }
            ([op isEqual:@"frames"] ? frames : mainFrames)[target] = rules;
            return LYRA_OK;
        }
        if ([op isEqual:@"open"]) return openPage(target, payload);
        if ([op isEqual:@"tray"]) return tray(payload);
        if ([op isEqual:@"appmenu"]) return appMenu(payload);
        if ([op isEqual:@"shortcut"]) return shortcut(target, payload);
        if ([op isEqual:@"shortcut_clear"]) { clearShortcuts(); return LYRA_OK; }
        if ([op isEqual:@"autostart"]) return autostart(payload);
        if ([op isEqual:@"notify"]) return notify(payload);
        if ([op isEqual:@"pick"]) return pick(target, payload);
        if ([op isEqual:@"browser"]) {
            NSURLComponents *c = [NSURLComponents componentsWithString:payload];
            if (!eventField(payload) || !bareAuthority(c) || ![c.scheme.lowercaseString isEqual:@"https"] || !c.URL) return LYRA_FAILED;
            return [NSWorkspace.sharedWorkspace openURL:c.URL] ? LYRA_OK : LYRA_FAILED;
        }
        if ([op isEqual:@"restart"]) return restartHost();
        if ([op isEqual:@"exit"]) { shutdownHost(); return LYRA_OK; }
        Page *page = pages[target];
        if (!page) return LYRA_FAILED;
        NSWindow *w = page.window;
        WKWebView *web = page.web;
        if ([op isEqual:@"show"]) [w orderFront:nil];
        else if ([op isEqual:@"hide"]) [w orderOut:nil];
        else if ([op isEqual:@"focus"]) focus(w);
        else if ([op isEqual:@"minimize"]) [w miniaturize:nil];
        else if ([op isEqual:@"drag"]) {
            if (!(NSEvent.pressedMouseButtons & 1)) return LYRA_OK;
            // The press went to the page, so it is not the current event anymore.
            [w performWindowDragWithEvent:[NSEvent mouseEventWithType:NSEventTypeLeftMouseDown location:w.mouseLocationOutsideOfEventStream
                modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime windowNumber:w.windowNumber context:nil
                eventNumber:0 clickCount:1 pressure:1]];
        }
        else if ([op isEqual:@"unminimize"]) [w deminiaturize:nil];
        else if ([op isEqual:@"close"]) closePage(page);
        else if ([op isEqual:@"reload"]) [web reload];
        else if ([op isEqual:@"back"]) [web goBack];
        else if ([op isEqual:@"forward"]) [web goForward];
        else if ([op isEqual:@"title"]) w.title = payload;
        else if ([op isEqual:@"zoom"]) {
            double zoom;
            if (!number(payload, &zoom) || zoom < 0.3 || zoom > 3) return LYRA_FAILED;
            if (@available(macOS 11.0, *)) web.pageZoom = zoom;
            else return LYRA_UNSUPPORTED;
        } else if ([op isEqual:@"bounds"]) {
            NSArray<NSString *> *s = [payload componentsSeparatedByString:@" "];
            double x = 0, y = 0, width, height;
            BOOL center = s.count == 3 && [s[0] isEqual:@"center"];
            if ((!center && (s.count != 4 || !number(s[0], &x) || !number(s[1], &y))) ||
                !number(s[s.count-2], &width) || !number(s.lastObject, &height) || !geometry(x, y, width, height)) return LYRA_FAILED;
            NSRect current = fromAppKit([w contentRectForFrameRect:w.frame]);
            NSRect content = fromAppKit(NSMakeRect(center ? current.origin.x : x, center ? current.origin.y : y, width, height));
            NSRect frame = [w frameRectForContentRect:content];
            // Preserve the requested frame origin from the top left, excluding the title bar from width/height.
            frame.origin.y -= frame.size.height - height;
            [w setFrame:frame display:YES];
            if (center) [w center];
        } else if ([op isEqual:@"navigate"]) {
            NSURL *url = [NSURL URLWithString:payload];
            if (!url.scheme.length) return LYRA_FAILED;
            [web loadRequest:[NSURLRequest requestWithURL:url]];
        } else if ([op isEqual:@"eval"]) [web evaluateJavaScript:payload completionHandler:nil];
        else if ([op isEqual:@"free"]) {
            noArg(web, "_clearBackForwardCache");
            // These private selectors are also guarded by noArg.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            noArg(web.configuration.processPool, "_clearWebProcessCache");
#pragma clang diagnostic pop
        } else if ([op isEqual:@"attention"]) [NSApp requestUserAttention:NSInformationalRequest];
        else if ([op isEqual:@"progress"]) {
            NSDockTile *tile = NSApp.dockTile;
            if ([payload isEqual:@"none"]) tile.contentView = nil;
            else {
                NSArray<NSString *> *s = [payload componentsSeparatedByString:@" "];
                double percent;
                if (s.count != 2 || ![@[@"normal", @"paused"] containsObject:s[0]] || !number(s[1], &percent) || percent < 0 || percent > 100)
                    return LYRA_FAILED;
                NSRect area = (NSRect){NSZeroPoint, tile.size};
                NSImageView *icon = [[NSImageView alloc] initWithFrame:area];
                icon.imageScaling = NSImageScaleProportionallyUpOrDown;
                icon.image = NSApp.applicationIconImage;
                NSProgressIndicator *bar = [[NSProgressIndicator alloc] initWithFrame:NSMakeRect(8, 10, area.size.width - 16, 12)];
                bar.indeterminate = NO;
                bar.maxValue = 100;
                bar.doubleValue = percent;
                if ([s[0] isEqual:@"paused"]) bar.alphaValue = 0.55;
                [icon addSubview:bar];
                tile.contentView = icon;
            }
            [tile display];
        } else return LYRA_UNSUPPORTED;
        return LYRA_OK;
    }
}

uint64_t lyra_host_query(const uint8_t *name, size_t nn, const uint8_t *target, size_t tn, uint8_t *out, size_t cap) {
    @autoreleasepool {
        if (!desktop || exited) return 0;
        NSString *n = text(name, nn), *t = text(target, tn), *value = nil;
        if (!n || !t) return 0;
        Page *page = pages[t];
        if ([n isEqual:@"secret"]) return copyValue(getSecret(t), out, cap);
        if ([n isEqual:@"url"]) value = page.web.URL.absoluteString;
        else if ([n isEqual:@"bounds"] && page) {
            NSRect r = page.window.frame;
            r.size = [page.window contentRectForFrameRect:r].size;
            r.origin.y = NSMaxY(page.window.frame) - r.size.height;
            value = formatRect(r);
        } else if ([n isEqual:@"flags"] && page) {
            NSWindow *w = page.window;
            NSMutableArray *flags = [NSMutableArray new];
            if (w.visible) [flags addObject:@"visible"];
            if (w.miniaturized) [flags addObject:@"minimized"];
            if (w.zoomed) [flags addObject:@"maximized"];
            if (w.styleMask & NSWindowStyleMaskFullScreen) [flags addObject:@"fullscreen"];
            value = [flags componentsJoinedByString:@" "];
        } else if ([n isEqual:@"screens"]) {
            NSMutableArray *rects = [NSMutableArray new];
            for (NSScreen *s in NSScreen.screens) [rects addObject:formatRect(s.visibleFrame)];
            value = [rects componentsJoinedByString:@"\n"];
        } else if ([n isEqual:@"theme"]) value = theme();
        else if ([n isEqual:@"exe"]) value = executable();
        else if ([n isEqual:@"webview"]) value = [NSBundle bundleForClass:WKWebView.class].infoDictionary[@"CFBundleShortVersionString"];
        else if ([n isEqual:@"autostart"] && bundled()) {
            if (@available(macOS 13.0, *)) value = SMAppService.mainAppService.status == SMAppServiceStatusEnabled ? @"1" : @"0";
        }
        return copyValue([value dataUsingEncoding:NSUTF8StringEncoding], out, cap);
    }
}
