// fast-ios lane agent: injected into an app started with `simctl spawn`.
// Gives the app a window scene without SpringBoard, keeps it drawing offscreen,
// and serves a line protocol on a Unix socket: shot <png> | tree | tap <x> <y> | type <text> | ping
#import <UIKit/UIKit.h>
#import <QuartzCore/QuartzCore.h>
#import <objc/runtime.h>
#import <objc/message.h>
#import <dlfcn.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

static NSString *gDir; static UIWindowScene *gScene; static id gDelegate; static NSDate *gT0; static BOOL gLaunched;
static void LOG(NSString *s) {
  NSString *line = [NSString stringWithFormat:@"%.3f %@\n", [[NSDate date] timeIntervalSince1970], s];
  NSString *p = [gDir stringByAppendingPathComponent:@"lane.log"];
  NSFileHandle *h = [NSFileHandle fileHandleForWritingAtPath:p];
  if (!h) { [line writeToFile:p atomically:NO encoding:NSUTF8StringEncoding error:nil]; return; }
  [h seekToEndOfFile]; [h writeData:[line dataUsingEncoding:NSUTF8StringEncoding]]; [h closeFile];
}
static UIWindow *MainWindow(void) {
  NSMutableArray *ws = [NSMutableArray array];
  for (UIScene *s in UIApplication.sharedApplication.connectedScenes)
    if ([s isKindOfClass:UIWindowScene.class]) [ws addObjectsFromArray:((UIWindowScene *)s).windows];
  if (gScene) [ws addObjectsFromArray:gScene.windows];
  UIWindow *w = ws.firstObject; for (UIWindow *x in ws) if (x.isKeyWindow) w = x;
  return w;
}
// A lane's scene has no status bar, so UIKit gives the window a top safe
// area of 0 and content sits higher than in a real launch. Add back what a
// launched app gets. fast-ios measures that once per app and simulator with
// a calibration launch (see Calibrate) and passes it as
// FASTIOS_LANE_SAFE_TOP; without it, use the screen's periphery inset
// (notch, Dynamic Island) or the classic status bar height. The private
// status bar height calls all answer 0 or a stale 24 pt in a lane scene.
static void FixSafeArea(UIWindow *w) {
  UIViewController *vc = w.rootViewController; if (!vc) return;
  [w layoutIfNeeded];
  CGFloat have = w.safeAreaInsets.top, want = 0;
  const char *env = getenv("FASTIOS_LANE_SAFE_TOP");
  UIEdgeInsets periph = UIEdgeInsetsZero;
  SEL ps = NSSelectorFromString(@"_peripheryInsets");
  if ([UIScreen.mainScreen respondsToSelector:ps]) periph = ((UIEdgeInsets (*)(id, SEL))objc_msgSend)(UIScreen.mainScreen, ps);
  CGFloat bar = UIDevice.currentDevice.userInterfaceIdiom == UIUserInterfaceIdiomPad ? 24 : 20;
  if (env) want = atof(env);
  else want = MAX(periph.top, bar);
  if (want > have) { UIEdgeInsets e = vc.additionalSafeAreaInsets; e.top += want - have; vc.additionalSafeAreaInsets = e; }
  [w setNeedsLayout]; [w layoutIfNeeded];
  LOG([NSString stringWithFormat:@"safe area top was %.1f; status bar %.1f, periphery %.1f; root view now %.1f", have, bar, periph.top, vc.view.safeAreaInsets.top]);
}
static void MakeScene(void) {
  UIApplication *app = UIApplication.sharedApplication;
  if (app.connectedScenes.count || gScene) return;
  SEL sel = NSSelectorFromString(@"_unassociatedWindowSceneForScreen:create:");
  if (![UIWindowScene respondsToSelector:sel]) { LOG(@"error: no unassociated scene API"); return; }
  gScene = ((id (*)(id, SEL, id, BOOL))objc_msgSend)(UIWindowScene.class, sel, UIScreen.mainScreen, YES);
  Class dc = nil;
  if ([app.delegate respondsToSelector:@selector(application:configurationForConnectingSceneSession:options:)])
    dc = [app.delegate application:app configurationForConnectingSceneSession:gScene.session options:(id)nil].delegateClass;
  if (!dc) {
    NSDictionary *m = [NSBundle.mainBundle objectForInfoDictionaryKey:@"UIApplicationSceneManifest"];
    NSString *n = [[m[@"UISceneConfigurations"][@"UIWindowSceneSessionRoleApplication"] firstObject] objectForKey:@"UISceneDelegateClassName"];
    if (n) dc = NSClassFromString(n);
  }
  if (!dc) dc = NSClassFromString(@"_TtC7SwiftUI16AppSceneDelegate");
  if (dc) {
    gDelegate = [dc new]; gScene.delegate = gDelegate;
    @try { [gDelegate scene:gScene willConnectToSession:gScene.session options:(id)nil]; }
    @catch (NSException *e) { LOG([NSString stringWithFormat:@"error: willConnect %@", e]); }
  }
  // UIKit app-delegate apps (no scene manifest) create their window themselves; attach it to our scene.
  UIWindow *w = MainWindow();
  if (!w && [app.delegate respondsToSelector:@selector(window)]) { w = [(id)app.delegate window]; w.windowScene = gScene; }
  w.hidden = NO; [w makeKeyWindow];
  FixSafeArea(w);
  LOG([NSString stringWithFormat:@"scene ready after %.2fs delegate=%@ window=%@", -[gT0 timeIntervalSinceNow], dc, NSStringFromCGRect(w.bounds)]);
}
static NSDictionary *Shot(NSString *path) {
  UIWindow *w = MainWindow(); if (!w) return @{@"ok": @NO, @"error": @"no window yet"};
  [w setNeedsLayout]; [w layoutIfNeeded]; [CATransaction flush];
  UIGraphicsImageRendererFormat *f = [UIGraphicsImageRendererFormat preferredFormat];
  UIGraphicsImageRenderer *r = [[UIGraphicsImageRenderer alloc] initWithBounds:w.bounds format:f];
  NSData *png = [r PNGDataWithActions:^(UIGraphicsImageRendererContext *c) { [w.layer renderInContext:c.CGContext]; }];
  BOOL ok = [png writeToFile:path atomically:YES];
  return @{@"ok": @(ok), @"path": path, @"bytes": @(png.length), @"width": @(w.bounds.size.width * f.scale), @"height": @(w.bounds.size.height * f.scale), @"scale": @(f.scale)};
}
static NSArray *Kids(id el) {
  NSInteger c = [el accessibilityElementCount];
  if (c != NSNotFound && c > 0) { NSMutableArray *k = [NSMutableArray array]; for (NSInteger i = 0; i < c; i++) { id e = [el accessibilityElementAtIndex:i]; if (e) [k addObject:e]; } return k; }
  if ([el accessibilityElements].count) return [el accessibilityElements];
  if ([el isKindOfClass:UIView.class]) return ((UIView *)el).subviews;
  return @[];
}
static void Walk(id el, NSMutableArray *out, NSMutableArray *objs, int depth) {
  if (depth > 60) return;
  if ([el isKindOfClass:UIView.class] && (((UIView *)el).isHidden || ((UIView *)el).alpha < 0.01)) return;
  if ([el isAccessibilityElement]) {
    CGRect f = [el accessibilityFrame];
    NSMutableDictionary *d = [@{@"label": [el accessibilityLabel] ?: @"", @"traits": @([el accessibilityTraits]),
      @"frame": @[@(f.origin.x), @(f.origin.y), @(f.size.width), @(f.size.height)]} mutableCopy];
    if ([el respondsToSelector:@selector(accessibilityIdentifier)] && [el accessibilityIdentifier].length) d[@"identifier"] = [el accessibilityIdentifier];
    if ([el accessibilityValue].length) d[@"value"] = [el accessibilityValue];
    [out addObject:d]; [objs addObject:el];
  }
  for (id k in Kids(el)) Walk(k, out, objs, depth + 1);
}
static NSDictionary *Tap(CGFloat x, CGFloat y) {
  UIWindow *w = MainWindow(); if (!w) return @{@"ok": @NO, @"error": @"no window yet"};
  CGPoint p = CGPointMake(x, y);
  UIView *v = [w hitTest:p withEvent:nil];
  for (UIView *c = v; c; c = c.superview) {
    if ([c isKindOfClass:UITextField.class] || [c isKindOfClass:UITextView.class]) { [c becomeFirstResponder]; return @{@"ok": @YES, @"via": @"focus", @"target": NSStringFromClass(c.class)}; }
    if ([c isKindOfClass:UIControl.class] && ((UIControl *)c).enabled) { [(UIControl *)c sendActionsForControlEvents:UIControlEventTouchUpInside]; return @{@"ok": @YES, @"via": @"control", @"target": NSStringFromClass(c.class)}; }
  }
  NSMutableArray *objs = [NSMutableArray array]; Walk(w, [NSMutableArray array], objs, 0);
  id best = nil; CGFloat area = CGFLOAT_MAX;
  for (id e in objs) { CGRect f = [e accessibilityFrame]; if (CGRectContainsPoint(f, p) && f.size.width * f.size.height < area) { best = e; area = f.size.width * f.size.height; } }
  if (!best) return @{@"ok": @NO, @"error": @"nothing tappable at point", @"hit": NSStringFromClass(v.class) ?: @""};
  if ([best accessibilityTraits] & UIAccessibilityTraitAdjustable) {}
  BOOL ok = [best accessibilityActivate];
  if (!ok) { // SwiftUI text fields: focus the backing UITextField if any
    for (UIView *c = v; c; c = c.superview) if ([c canBecomeFirstResponder]) { ok = [c becomeFirstResponder]; break; }
  }
  return @{@"ok": @(ok), @"via": @"accessibility", @"label": [best accessibilityLabel] ?: @""};
}
static UIResponder *gFirst;
@implementation UIResponder (FastIOSLane)
- (void)fios_findFirst:(id)s { gFirst = self; }
@end
static NSDictionary *Type(NSString *text) {
  gFirst = nil; [UIApplication.sharedApplication sendAction:@selector(fios_findFirst:) to:nil from:nil forEvent:nil];
  if (![gFirst conformsToProtocol:@protocol(UIKeyInput)]) return @{@"ok": @NO, @"error": @"no focused text input; tap a text field first"};
  [(id<UIKeyInput>)gFirst insertText:text];
  return @{@"ok": @YES, @"target": NSStringFromClass(gFirst.class)};
}
static NSDictionary *LaneHandle(NSString *line) {
  NSString *t = [line stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
  NSRange sp = [t rangeOfString:@" "]; NSString *cmd = sp.location == NSNotFound ? t : [t substringToIndex:sp.location];
  NSString *arg = sp.location == NSNotFound ? @"" : [t substringFromIndex:sp.location + 1];
  if ([cmd isEqual:@"ping"]) return @{@"ok": @YES, @"pid": @(getpid()), @"bundleId": NSBundle.mainBundle.bundleIdentifier ?: @"", @"window": MainWindow() ? @YES : @NO, @"uptime": @(-[gT0 timeIntervalSinceNow])};
  if ([cmd isEqual:@"shot"]) return Shot(arg.length ? arg : [gDir stringByAppendingPathComponent:@"screen.png"]);
  if ([cmd isEqual:@"tree"]) { UIWindow *w = MainWindow(); if (!w) return @{@"ok": @NO, @"error": @"no window yet"}; NSMutableArray *out = [NSMutableArray array]; Walk(w, out, [NSMutableArray array], 0); return @{@"ok": @YES, @"elements": out}; }
  if ([cmd isEqual:@"tap"]) { NSArray *a = [arg componentsSeparatedByString:@" "]; if (a.count != 2) return @{@"ok": @NO, @"error": @"usage: tap <x> <y>"}; return Tap([a[0] doubleValue], [a[1] doubleValue]); }
  if ([cmd isEqual:@"type"]) return Type(arg);
  return @{@"ok": @NO, @"error": [@"unknown command: " stringByAppendingString:cmd]};
}
static void Serve(NSString *path) {
  int fd = socket(AF_UNIX, SOCK_STREAM, 0); struct sockaddr_un a = {0}; a.sun_family = AF_UNIX;
  strlcpy(a.sun_path, path.fileSystemRepresentation, sizeof a.sun_path); unlink(a.sun_path);
  if (bind(fd, (struct sockaddr *)&a, sizeof a) || listen(fd, 8)) { LOG([NSString stringWithFormat:@"error: socket %s", strerror(errno)]); return; }
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    for (;;) {
      int c = accept(fd, NULL, NULL); if (c < 0) continue;
      int one = 1; setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
      dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        FILE *in = fdopen(dup(c), "r"); char *buf = NULL; size_t cap = 0; ssize_t n;
        while ((n = getline(&buf, &cap, in)) > 0) {
          NSString *line = [[NSString alloc] initWithBytes:buf length:n encoding:NSUTF8StringEncoding] ?: @"";
          __block NSDictionary *r;
          dispatch_sync(dispatch_get_main_queue(), ^{ @try { r = LaneHandle(line); } @catch (NSException *e) { r = @{@"ok": @NO, @"error": e.reason ?: @"exception"}; } });
          NSMutableData *d = [[NSJSONSerialization dataWithJSONObject:r options:0 error:nil] mutableCopy]; [d appendBytes:"\n" length:1];
          write(c, d.bytes, d.length);
        }
        free(buf); fclose(in); close(c);
      });
    }
  });
}
// Calibration: the app was started by `simctl launch`, so it has a real
// scene and status bar. Write its root view's top safe area to
// $FASTIOS_LANE_DIR/safe-top and serve nothing.
static void Calibrate(int tries) {
  UIWindow *w = MainWindow(); UIView *v = w.rootViewController.view;
  if (v && (v.safeAreaInsets.top > 0 || tries > 30)) {
    [[NSString stringWithFormat:@"%.1f", v.safeAreaInsets.top] writeToFile:[gDir stringByAppendingPathComponent:@"safe-top"] atomically:YES encoding:NSUTF8StringEncoding error:nil];
    return;
  }
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.1 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{ Calibrate(tries + 1); });
}
// An app without a scene manifest (UIKit app delegate only) never gets
// application:didFinishLaunchingWithOptions: in a spawned process: UIKit
// waits for SpringBoard to hand it a scene first. Give it our scene, call
// the launch methods ourselves, and attach the window the delegate made.
static void LegacyLaunch(void) {
  UIApplication *app = UIApplication.sharedApplication;
  if (gLaunched || gScene || app.connectedScenes.count) return;
  if ([NSBundle.mainBundle objectForInfoDictionaryKey:@"UIApplicationSceneManifest"]) return;
  SEL sel = NSSelectorFromString(@"_unassociatedWindowSceneForScreen:create:");
  if (![UIWindowScene respondsToSelector:sel]) { LOG(@"error: no unassociated scene API"); return; }
  gScene = ((id (*)(id, SEL, id, BOOL))objc_msgSend)(UIWindowScene.class, sel, UIScreen.mainScreen, YES);
  id<UIApplicationDelegate> d = app.delegate;
  @try {
    if ([d respondsToSelector:@selector(application:willFinishLaunchingWithOptions:)]) [d application:app willFinishLaunchingWithOptions:@{}];
    if ([d respondsToSelector:@selector(application:didFinishLaunchingWithOptions:)]) [d application:app didFinishLaunchingWithOptions:@{}];
  } @catch (NSException *e) { LOG([NSString stringWithFormat:@"error: didFinishLaunching %@", e]); }
  UIWindow *w = [d respondsToSelector:@selector(window)] ? [(id)d window] : nil;
  if (!w) { LOG(@"error: the app delegate made no window"); return; }
  w.windowScene = gScene; w.hidden = NO; [w makeKeyWindow];
  FixSafeArea(w);
  LOG([NSString stringWithFormat:@"legacy launch: scene ready after %.2fs window=%@", -[gT0 timeIntervalSinceNow], NSStringFromCGRect(w.bounds)]);
}
__attribute__((constructor)) static void LaneInit(void) {
  const char *d = getenv("FASTIOS_LANE_DIR"); if (!d) return;
  gT0 = [NSDate date]; gDir = @(d);
  [[NSFileManager defaultManager] createDirectoryAtPath:gDir withIntermediateDirectories:YES attributes:nil error:nil];
  if (getenv("FASTIOS_LANE_CALIBRATE")) {
    [[NSNotificationCenter defaultCenter] addObserverForName:UIApplicationDidFinishLaunchingNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) { Calibrate(0); }];
    return;
  }
  if (getenv("FASTIOS_LANE_AX")) {
    void *h = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW);
    void (*a)(int) = dlsym(h, "_AXSApplicationAccessibilitySetEnabled"); if (a) a(1);
  }
  LOG([NSString stringWithFormat:@"loaded pid %d %@", getpid(), NSBundle.mainBundle.bundleIdentifier]);
  Serve([gDir stringByAppendingPathComponent:@"lane.sock"]);
  [[NSNotificationCenter defaultCenter] addObserverForName:UIApplicationDidFinishLaunchingNotification object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *n) {
    gLaunched = YES;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.05 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{ MakeScene(); });
  }];
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.0 * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{ LegacyLaunch(); });
}
