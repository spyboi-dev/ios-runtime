// GuestWebKit implementation. See GuestWebKit.h for the
// bridge contract. Loads are synchronous: the host
// parses and paints inside the load bridge call, then
// the guest polls navigation events and delivers them
// to the delegate before the load call returns.
#import "GuestWebKit.h"

#ifndef NULL
#define NULL ((void *)0)
#endif

static long gw_strlen(const char *text) {
    long length = 0;
    while (text[length]) {
        length++;
    }
    return length;
}

// Parse a decimal double ("-12.5e3") without libm/libc.
static double gw_parse_double(const char *text) {
    double value = 0;
    double sign = 1;
    long index = 0;
    if (text[index] == '-') {
        sign = -1;
        index++;
    } else if (text[index] == '+') {
        index++;
    }
    while (text[index] >= '0' && text[index] <= '9') {
        value = value * 10 + (text[index] - '0');
        index++;
    }
    if (text[index] == '.') {
        index++;
        double place = 0.1;
        while (text[index] >= '0' && text[index] <= '9') {
            value += (text[index] - '0') * place;
            place *= 0.1;
            index++;
        }
    }
    if (text[index] == 'e' || text[index] == 'E') {
        index++;
        long exponent = 0;
        long exponentSign = 1;
        if (text[index] == '-') {
            exponentSign = -1;
            index++;
        } else if (text[index] == '+') {
            index++;
        }
        while (text[index] >= '0' && text[index] <= '9') {
            exponent = exponent * 10 + (text[index] - '0');
            index++;
        }
        while (exponent > 0) {
            value = exponentSign > 0 ? value * 10 : value / 10;
            exponent--;
        }
    }
    return value * sign;
}

static char gw_eval_buffer[8192];
static char gw_string_buffer[1024];

// --- WKPreferences ----------------------------------------

@implementation WKPreferences

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _javaScriptEnabled = YES;
    _javaScriptCanOpenWindowsAutomatically = NO;
    _minimumFontSize = 0;
    return self;
}

- (BOOL)javaScriptEnabled {
    return _javaScriptEnabled;
}

- (void)setJavaScriptEnabled:(BOOL)enabled {
    _javaScriptEnabled = enabled;
}

- (BOOL)javaScriptCanOpenWindowsAutomatically {
    return _javaScriptCanOpenWindowsAutomatically;
}

- (void)setJavaScriptCanOpenWindowsAutomatically:(BOOL)enabled {
    _javaScriptCanOpenWindowsAutomatically = enabled;
}

- (CGFloat)minimumFontSize {
    return _minimumFontSize;
}

- (void)setMinimumFontSize:(CGFloat)size {
    _minimumFontSize = size;
}

@end

// --- WKUserScript -----------------------------------------

@implementation WKUserScript

- (id)initWithSource:(NSString *)source
       injectionTime:(WKUserScriptInjectionTime)injectionTime
    forMainFrameOnly:(BOOL)forMainFrameOnly {
    self = [super init];
    if (!self) {
        return nil;
    }
    _source = source;
    _injectionTime = injectionTime;
    _forMainFrameOnly = forMainFrameOnly;
    return self;
}

- (NSString *)source {
    return _source;
}

- (WKUserScriptInjectionTime)injectionTime {
    return _injectionTime;
}

- (BOOL)isForMainFrameOnly {
    return _forMainFrameOnly;
}

@end

// --- WKUserContentController ------------------------------

@implementation WKUserContentController

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _userScripts = [NSMutableArray array];
    return self;
}

- (NSArray *)userScripts {
    return _userScripts;
}

- (void)addUserScript:(WKUserScript *)script {
    if (script) {
        [_userScripts addObject:script];
    }
}

- (void)removeAllUserScripts {
    _userScripts = [NSMutableArray array];
}

@end

// --- WKWebsiteDataStore -----------------------------------

@implementation WKWebsiteDataStore

+ (WKWebsiteDataStore *)defaultDataStore {
    static WKWebsiteDataStore *store = nil;
    if (!store) {
        store = [[WKWebsiteDataStore alloc] init];
        store->_persistent = YES;
    }
    return store;
}

+ (WKWebsiteDataStore *)nonPersistentDataStore {
    WKWebsiteDataStore *store = [[WKWebsiteDataStore alloc] init];
    store->_persistent = NO;
    return store;
}

- (BOOL)isPersistent {
    return _persistent;
}

@end

// --- WKProcessPool ----------------------------------------

@implementation WKProcessPool
@end

// --- WKWebViewConfiguration -------------------------------

@implementation WKWebViewConfiguration

- (id)init {
    self = [super init];
    if (!self) {
        return nil;
    }
    _preferences = [[WKPreferences alloc] init];
    _userContentController = [[WKUserContentController alloc] init];
    _websiteDataStore = [WKWebsiteDataStore defaultDataStore];
    _processPool = [[WKProcessPool alloc] init];
    return self;
}

- (WKPreferences *)preferences {
    return _preferences;
}

- (void)setPreferences:(WKPreferences *)preferences {
    _preferences = preferences;
}

- (WKUserContentController *)userContentController {
    return _userContentController;
}

- (void)setUserContentController:(WKUserContentController *)controller {
    _userContentController = controller;
}

- (WKWebsiteDataStore *)websiteDataStore {
    return _websiteDataStore;
}

- (void)setWebsiteDataStore:(WKWebsiteDataStore *)store {
    _websiteDataStore = store;
}

- (WKProcessPool *)processPool {
    return _processPool;
}

- (void)setProcessPool:(WKProcessPool *)pool {
    _processPool = pool;
}

@end

// --- WKNavigation -----------------------------------------

@implementation WKNavigation
@end

// --- WKScrollView (internal) ------------------------------
//
// The web view's scroll view: a guest UIScrollView that
// forwards every offset change to the media bridge so
// the host repaints the web content shifted.

@interface WKScrollView : UIScrollView {
@public
    WKWebView *_webView;
}
@end

@implementation WKScrollView

- (void)setContentOffset:(CGPoint)offset animated:(BOOL)animated {
    [super setContentOffset:offset animated:animated];
    if (_webView) {
        IOSGuestMediaBridge(5, _webView, 0, 0, 0, 0, [self contentOffset].y);
    }
}

@end

// --- WKWebView --------------------------------------------

@implementation WKWebView

- (id)initWithFrame:(CGRect)frame {
    return [self initWithFrame:frame
                 configuration:[[WKWebViewConfiguration alloc] init]];
}

- (id)initWithFrame:(CGRect)frame
      configuration:(WKWebViewConfiguration *)configuration {
    self = [super initWithFrame:frame];
    if (!self) {
        return nil;
    }
    _configuration = configuration ? configuration
                                   : [[WKWebViewConfiguration alloc] init];
    // The UIView initializer reported kind 0 (WKWebView
    // lives outside the UIKit dylib's kind table);
    // re-report as kind 25 so the host records the
    // web-view mirror.
    IOSGuestViewCreated(self, 25, frame.origin.x, frame.origin.y,
                        frame.size.width, frame.size.height);
    [self setClipsToBounds:YES];
    _scrollView = [[WKScrollView alloc]
        initWithFrame:CGRectMake(0, 0, frame.size.width, frame.size.height)];
    ((WKScrollView *)_scrollView)->_webView = self;
    [_scrollView setShowsVerticalScrollIndicator:NO];
    [_scrollView setShowsHorizontalScrollIndicator:NO];
    [self addSubview:_scrollView];
    IOSGuestMediaBridge(1, self, (long)_scrollView, 0, 0, 0, 0.0);
    return self;
}

- (void)setFrame:(CGRect)frame {
    [super setFrame:frame];
    if (_scrollView) {
        [_scrollView setFrame:CGRectMake(0, 0, frame.size.width, frame.size.height)];
        IOSGuestMediaBridge(5, self, 0, 0, 0, 0,
                            [_scrollView contentOffset].y);
    }
}

- (void)layoutSubviews {
    [super layoutSubviews];
    if (_scrollView) {
        CGRect bounds = [self bounds];
        CGRect scrollFrame = [_scrollView frame];
        if (scrollFrame.size.width != bounds.size.width ||
            scrollFrame.size.height != bounds.size.height) {
            [_scrollView setFrame:CGRectMake(0, 0, bounds.size.width,
                                             bounds.size.height)];
        }
    }
}

- (WKWebViewConfiguration *)configuration {
    return _configuration;
}

- (UIScrollView *)scrollView {
    return _scrollView;
}

- (id)navigationDelegate {
    return _navigationDelegate;
}

- (void)setNavigationDelegate:(id)delegate {
    _navigationDelegate = delegate;
    IOSGuestMediaBridge(11, self, (long)delegate, 0, 0, 0, 0.0);
}

- (void)gw_syncScrollContentSize {
    double height = gw_call_double(13, self);
    [_scrollView setContentSize:CGSizeMake([self bounds].size.width, height)];
}

- (void)gw_pollEvents {
    for (long round = 0; round < 8; round++) {
        long event = gw_call(12, self);
        if (event == 0) {
            break;
        }
        if (!_navigationDelegate) {
            continue;
        }
        if (event == 1 &&
            [_navigationDelegate respondsToSelector:
                                     @selector(webView:
                                                   didStartProvisionalNavigation:)]) {
            [_navigationDelegate webView:self
                didStartProvisionalNavigation:_currentNavigation];
        } else if (event == 2 &&
                   [_navigationDelegate respondsToSelector:
                                            @selector(webView:
                                                          didFinishNavigation:)]) {
            [_navigationDelegate webView:self
                didFinishNavigation:_currentNavigation];
        } else if (event == 3 &&
                   [_navigationDelegate respondsToSelector:
                                            @selector(webView:
                                                          didFailNavigation:
                                                          withError:)]) {
            NSError *error = [NSError errorWithDomain:@"WKErrorDomain"
                                                 code:1
                                             userInfo:nil];
            [_navigationDelegate webView:self
                didFailNavigation:_currentNavigation
                        withError:error];
        }
    }
}

- (WKNavigation *)gw_finishLoad:(long)navId {
    WKNavigation *navigation = [[WKNavigation alloc] init];
    navigation->_navId = navId;
    _currentNavigation = navigation;
    [self gw_syncScrollContentSize];
    [self gw_pollEvents];
    return navigation;
}

- (WKNavigation *)loadHTMLString:(NSString *)string baseURL:(NSURL *)baseURL {
    _lastHTML = string;
    _lastWasHTML = YES;
    _urlString = baseURL ? [baseURL absoluteString] : @"about:blank";
    const char *utf8 = string ? [string UTF8String] : "";
    long navId = IOSGuestMediaBridge(2, self, (long)utf8, gw_strlen(utf8), 0, 0, 0.0);
    return [self gw_finishLoad:navId];
}

- (WKNavigation *)loadRequest:(NSURLRequest *)request {
    NSString *urlString = [[request URL] absoluteString];
    _lastURL = urlString;
    _lastWasHTML = NO;
    _urlString = urlString;
    const char *utf8 = urlString ? [urlString UTF8String] : "";
    long navId = IOSGuestMediaBridge(3, self, (long)utf8, gw_strlen(utf8), 0, 0, 0.0);
    return [self gw_finishLoad:navId];
}

- (void)evaluateJavaScript:(NSString *)javaScriptString
         completionHandler:(void (^)(id result, NSError *error))completionHandler {
    const char *utf8 = javaScriptString ? [javaScriptString UTF8String] : "";
    long length = IOSGuestMediaBridge(4, self, (long)utf8, gw_strlen(utf8),
                                      (long)gw_eval_buffer,
                                      (long)sizeof(gw_eval_buffer) - 1, 0.0);
    if (length < 0) {
        if (completionHandler) {
            NSError *error = [NSError errorWithDomain:@"WKErrorDomain"
                                                 code:4
                                             userInfo:nil];
            completionHandler(nil, error);
        }
        return;
    }
    gw_eval_buffer[length] = 0;
    id result = nil;
    char tag = gw_eval_buffer[0];
    if (tag == 'n') {
        result = [NSNumber numberWithDouble:gw_parse_double(gw_eval_buffer + 1)];
    } else if (tag == 'b') {
        result = [NSNumber numberWithBool:gw_eval_buffer[1] == 't'];
    } else if (tag == 's') {
        result = [NSString stringWithUTF8String:gw_eval_buffer + 1];
    } else if (tag == '0') {
        result = [NSNull null];
    } else {
        result = nil;
    }
    if (completionHandler) {
        completionHandler(result, nil);
    }
}

- (NSString *)title {
    long length = IOSGuestMediaBridge(7, self, (long)gw_string_buffer,
                                      (long)sizeof(gw_string_buffer) - 1, 0, 0, 0.0);
    if (length <= 0) {
        return @"";
    }
    gw_string_buffer[length] = 0;
    return [NSString stringWithUTF8String:gw_string_buffer];
}

- (NSURL *)URL {
    if (!_urlString) {
        return nil;
    }
    return [NSURL URLWithString:_urlString];
}

- (double)estimatedProgress {
    return gw_call_double(9, self);
}

- (BOOL)isLoading {
    return gw_call(10, self) != 0;
}

- (void)stopLoading {
    // Loads complete synchronously inside the load call;
    // nothing is in flight to cancel. Drain any events
    // the delegate has not seen without delivering them.
    for (long round = 0; round < 8; round++) {
        if (gw_call(12, self) == 0) {
            break;
        }
    }
}

- (WKNavigation *)reload {
    if (_lastWasHTML && _lastHTML) {
        NSURL *base = _urlString ? [NSURL URLWithString:_urlString] : nil;
        return [self loadHTMLString:_lastHTML baseURL:base];
    }
    if (_lastURL) {
        return [self loadRequest:[NSURLRequest
                                     requestWithURL:[NSURL URLWithString:_lastURL]]];
    }
    return nil;
}

- (BOOL)canGoBack {
    return NO;
}

- (BOOL)canGoForward {
    return NO;
}

- (WKNavigation *)goBack {
    return nil;
}

- (WKNavigation *)goForward {
    return nil;
}

@end
