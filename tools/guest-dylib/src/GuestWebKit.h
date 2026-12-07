// GuestWebKit: the guest WebKit dylib. WKWebView and
// friends implemented in guest code (GuestWebKit.m),
// shipping as a real arm64 Mach-O dylib in the guest
// system image at
// /System/Library/Frameworks/WebKit.framework, so guest
// apps bind their WebKit imports into guest code and
// covered selectors run as guest IMPs.
//
// State lives in the guest objects. Presentation stays
// host-side: the guest calls IOSGuestMediaBridge
// (bridge index 1020) with an op code in x0 and the web
// view address in x1; the host parses the HTML subset,
// runs JavaScript in a Boa-backed JSContext, and paints
// the laid-out blocks into the mirror view's layer
// contents. Navigation delegate callbacks are delivered
// guest-side by polling bridge op 12 after each load
// (synchronous model: loads complete inside the load
// call).
#ifndef GUEST_WEBKIT_H
#define GUEST_WEBKIT_H

#import "GuestUIKit.h"

// --- Host media bridge ------------------------------------
//
// Implemented host-side in crates/android-bridge/src/
// guest_media.rs (call_web_op). Op codes: 1 created
// (a2 = scroll view), 2 loadHTML (a2 = UTF-8 ptr,
// a3 = length) -> nav id, 3 loadRequest (a2 = URL ptr,
// a3 = length) -> nav id, 4 evalJS (a2 = script ptr,
// a3 = length, a4 = out buffer, a5 = capacity) -> repr
// length or -1, 5 setScroll (d0 = offset y), 6 getScroll
// -> double bits, 7 title (a2 = out, a3 = capacity) ->
// length, 8 url (a2 = out, a3 = capacity) -> length,
// 9 progress -> double bits, 10 loading -> 0/1,
// 11 setDelegate (a2 = delegate), 12 pollEvent -> 0/1/2/3,
// 13 contentHeight -> double bits. Double results carry
// their bits in the long return (and in v0 host-side).
long IOSGuestMediaBridge(long op, id web, long a2, long a3, long a4, long a5,
                         double d0);

static inline long gw_call(long op, id web) {
    return IOSGuestMediaBridge(op, web, 0, 0, 0, 0, 0.0);
}

static inline double gw_call_double(long op, id web) {
    union {
        long i;
        double d;
    } bits;
    bits.i = IOSGuestMediaBridge(op, web, 0, 0, 0, 0, 0.0);
    return bits.d;
}

// --- Foundation classes the host serves -------------------
//
// NSURL, NSURLRequest, and NSError are host Foundation
// classes; guest WebKit code only declares the surface
// it sends. Message sends dispatch host-side.

@interface NSURL : NSObject
+ (NSURL *)URLWithString:(NSString *)string;
- (NSString *)absoluteString;
@end

@interface NSURLRequest : NSObject
+ (NSURLRequest *)requestWithURL:(NSURL *)url;
- (NSURL *)URL;
@end

@interface NSError : NSObject
+ (NSError *)errorWithDomain:(NSString *)domain
                        code:(NSInteger)code
                    userInfo:(NSDictionary *)userInfo;
- (NSString *)domain;
- (NSInteger)code;
@end

// --- WKPreferences ----------------------------------------

@interface WKPreferences : NSObject {
@public
    BOOL _javaScriptEnabled;
    BOOL _javaScriptCanOpenWindowsAutomatically;
    CGFloat _minimumFontSize;
}
- (BOOL)javaScriptEnabled;
- (void)setJavaScriptEnabled:(BOOL)enabled;
- (BOOL)javaScriptCanOpenWindowsAutomatically;
- (void)setJavaScriptCanOpenWindowsAutomatically:(BOOL)enabled;
- (CGFloat)minimumFontSize;
- (void)setMinimumFontSize:(CGFloat)size;
@end

// --- WKUserScript -----------------------------------------

typedef NSInteger WKUserScriptInjectionTime;
enum {
    WKUserScriptInjectionTimeAtDocumentStart = 0,
    WKUserScriptInjectionTimeAtDocumentEnd = 1,
};

@interface WKUserScript : NSObject {
@public
    NSString *_source;
    WKUserScriptInjectionTime _injectionTime;
    BOOL _forMainFrameOnly;
}
- (id)initWithSource:(NSString *)source
       injectionTime:(WKUserScriptInjectionTime)injectionTime
    forMainFrameOnly:(BOOL)forMainFrameOnly;
- (NSString *)source;
- (WKUserScriptInjectionTime)injectionTime;
- (BOOL)isForMainFrameOnly;
@end

// --- WKUserContentController ------------------------------

@interface WKUserContentController : NSObject {
@public
    NSMutableArray *_userScripts;
}
- (NSArray *)userScripts;
- (void)addUserScript:(WKUserScript *)script;
- (void)removeAllUserScripts;
@end

// --- WKWebsiteDataStore -----------------------------------

@interface WKWebsiteDataStore : NSObject {
@public
    BOOL _persistent;
}
+ (WKWebsiteDataStore *)defaultDataStore;
+ (WKWebsiteDataStore *)nonPersistentDataStore;
- (BOOL)isPersistent;
@end

// --- WKProcessPool ----------------------------------------

@interface WKProcessPool : NSObject
@end

// --- WKWebViewConfiguration -------------------------------

@interface WKWebViewConfiguration : NSObject {
@public
    WKPreferences *_preferences;
    WKUserContentController *_userContentController;
    WKWebsiteDataStore *_websiteDataStore;
    WKProcessPool *_processPool;
}
- (WKPreferences *)preferences;
- (void)setPreferences:(WKPreferences *)preferences;
- (WKUserContentController *)userContentController;
- (void)setUserContentController:(WKUserContentController *)controller;
- (WKWebsiteDataStore *)websiteDataStore;
- (void)setWebsiteDataStore:(WKWebsiteDataStore *)store;
- (WKProcessPool *)processPool;
- (void)setProcessPool:(WKProcessPool *)pool;
@end

// --- WKNavigation -----------------------------------------

@interface WKNavigation : NSObject {
@public
    long _navId;
}
@end

// --- WKNavigationDelegate ---------------------------------

@class WKWebView;

@protocol WKNavigationDelegate
@optional
- (void)webView:(WKWebView *)webView
    didStartProvisionalNavigation:(WKNavigation *)navigation;
- (void)webView:(WKWebView *)webView
    didCommitNavigation:(WKNavigation *)navigation;
- (void)webView:(WKWebView *)webView
    didFinishNavigation:(WKNavigation *)navigation;
- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error;
- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error;
@end

// --- WKWebView --------------------------------------------

@interface WKWebView : UIView {
@public
    WKWebViewConfiguration *_configuration;
    UIScrollView *_scrollView;
    id _navigationDelegate;
    WKNavigation *_currentNavigation;
    NSString *_urlString;
    NSString *_lastHTML;
    NSString *_lastURL;
    BOOL _lastWasHTML;
}
- (id)initWithFrame:(CGRect)frame
      configuration:(WKWebViewConfiguration *)configuration;
- (WKWebViewConfiguration *)configuration;
- (WKNavigation *)loadHTMLString:(NSString *)string baseURL:(NSURL *)baseURL;
- (WKNavigation *)loadRequest:(NSURLRequest *)request;
- (void)evaluateJavaScript:(NSString *)javaScriptString
         completionHandler:(void (^)(id result, NSError *error))completionHandler;
- (UIScrollView *)scrollView;
- (id)navigationDelegate;
- (void)setNavigationDelegate:(id)delegate;
- (NSString *)title;
- (NSURL *)URL;
- (double)estimatedProgress;
- (BOOL)isLoading;
- (void)stopLoading;
- (WKNavigation *)reload;
- (BOOL)canGoBack;
- (BOOL)canGoForward;
- (WKNavigation *)goBack;
- (WKNavigation *)goForward;
@end

#endif
