// Guest webview fixture: a guest app exercising the
// guest WebKit dylib end to end (HTML load with title,
// heading, colored div and paragraphs; navigation
// delegate order; JavaScript evaluation; scroll offset;
// data: URL load; failing https load; reload). Links
// WebKit and UIKit by install name; the guest system
// image supplies both guest dylibs.
#import "GuestWebKit.h"

#ifndef NULL
#define NULL ((void *)0)
#endif

@class UIApplication;

NSString *NSStringFromClass(Class aClass);

static NSString *kFixtureHTML =
    @"<html><head><title>Fixture Page</title></head><body>"
    @"<h1>Heading One</h1>"
    @"<div style=\"background-color: #2244cc; color: white;\">Blue banner text</div>"
    @"<p>First paragraph with enough words to wrap across the width of the guest web view.</p>"
    @"<p>Second paragraph keeps the page growing so the content height passes the viewport.</p>"
    @"<p>Third paragraph adds more lines of body text for the scroll proof below.</p>"
    @"<p>Fourth paragraph sits lower on the page, past the first screen of content.</p>"
    @"<p>Fifth paragraph continues the filler so scrolling reveals new text at the bottom.</p>"
    @"<p>Sixth paragraph pushes the page well past two viewport heights of body copy.</p>"
    @"<p>Seventh paragraph keeps the scroll range comfortably beyond the test offset.</p>"
    @"<p>Eighth paragraph is the last filler block before the final marker line.</p>"
    @"<p>Final paragraph marker text for the scroll proof.</p>"
    @"</body></html>";

static NSString *kDataURL =
    @"data:text/html;base64,PGh0bWw+PGhlYWQ+PHRpdGxlPkRhdGEgUGFnZTwvdGl0bGU+PC9oZWFkPjxib2R5PjxoMT5EYXRhIEhlYWRpbmc8L2gxPjxwPkxvYWRlZCBmcm9tIGEgZGF0YSBVUkwgcmVxdWVzdCBpbiB0aGUgZ3Vlc3Qgd2ViIHZpZXcuPC9wPjwvYm9keT48L2h0bWw+";

@interface WebViewController : UIViewController <WKNavigationDelegate> {
@public
    WKWebView *_webView;
    NSMutableString *_order;
    UILabel *_orderLabel;
    UILabel *_titleLabel;
    UILabel *_urlLabel;
    UILabel *_jsLabel;
    UILabel *_docTitleLabel;
    UILabel *_offsetLabel;
    UILabel *_progressLabel;
    UILabel *_configLabel;
}
@end

@implementation WebViewController

- (UILabel *)labelAt:(CGRect)frame text:(NSString *)text {
    UILabel *label = [[UILabel alloc] initWithFrame:frame];
    label.text = text;
    label.font = [UIFont systemFontOfSize:14];
    [self.view addSubview:label];
    return label;
}

- (UIButton *)buttonAt:(CGRect)frame title:(NSString *)title action:(SEL)action {
    UIButton *button = [UIButton buttonWithType:UIButtonTypeSystem];
    button.frame = frame;
    [button setTitle:title forState:UIControlStateNormal];
    [button addTarget:self action:action forControlEvents:UIControlEventTouchUpInside];
    [self.view addSubview:button];
    return button;
}

- (void)appendEvent:(NSString *)event {
    if ([_order length] > 0) {
        [_order appendString:@","];
    }
    [_order appendString:event];
    _orderLabel.text = _order;
}

- (void)refreshReadbacks {
    _titleLabel.text = [NSString stringWithFormat:@"Title: %@", [_webView title]];
    _urlLabel.text = [NSString stringWithFormat:@"URL: %@", [[_webView URL] absoluteString]];
    _progressLabel.text = [NSString stringWithFormat:@"P:%.1f L:%d",
                                                      [_webView estimatedProgress],
                                                      [_webView isLoading] ? 1 : 0];
    _offsetLabel.text = [NSString stringWithFormat:@"Offset: %.0f H: %.0f",
                                                    [[_webView scrollView] contentOffset].y,
                                                    [[_webView scrollView] contentSize].height];
}

- (void)webView:(WKWebView *)webView
    didStartProvisionalNavigation:(WKNavigation *)navigation {
    [self appendEvent:@"start"];
}

- (void)webView:(WKWebView *)webView
    didFinishNavigation:(WKNavigation *)navigation {
    [self appendEvent:@"finish"];
    [self refreshReadbacks];
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
    [self appendEvent:@"fail"];
    [self refreshReadbacks];
}

- (void)evalTapped:(id)sender {
    [_webView evaluateJavaScript:@"1+2"
               completionHandler:^(id result, NSError *error) {
                   if ([result isKindOfClass:[NSNumber class]]) {
                       _jsLabel.text = [NSString stringWithFormat:@"JS: %g", [result doubleValue]];
                   } else {
                       _jsLabel.text = @"JS: error";
                   }
               }];
    [_webView evaluateJavaScript:@"document.title"
               completionHandler:^(id result, NSError *error) {
                   _docTitleLabel.text = [NSString stringWithFormat:@"DocTitle: %@", result];
               }];
}

- (void)scrollTapped:(id)sender {
    [[_webView scrollView] setContentOffset:CGPointMake(0, 260) animated:NO];
    [self refreshReadbacks];
}

- (void)dataTapped:(id)sender {
    [_webView loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:kDataURL]]];
}

- (void)failTapped:(id)sender {
    [_webView loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:@"https://example.com/page"]]];
}

- (void)reloadTapped:(id)sender {
    [_webView reload];
    [_webView stopLoading];
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.title = @"WebKit";
    self.view.backgroundColor = [UIColor whiteColor];
    _order = [NSMutableString stringWithString:@""];

    UILabel *title = [self labelAt:CGRectMake(20, 55, 350, 30) text:@"Guest WebKit"];
    title.font = [UIFont boldSystemFontOfSize:22];

    WKWebViewConfiguration *config = [[WKWebViewConfiguration alloc] init];
    config.preferences.javaScriptEnabled = YES;
    config.websiteDataStore = [WKWebsiteDataStore defaultDataStore];

    _webView = [[WKWebView alloc] initWithFrame:CGRectMake(20, 100, 350, 300)
                                  configuration:config];
    _webView.navigationDelegate = self;
    [self.view addSubview:_webView];

    WKWebViewConfiguration *readback = [_webView configuration];
    _configLabel = [self labelAt:CGRectMake(20, 700, 350, 30) text:@""];
    _configLabel.text = [NSString stringWithFormat:@"Cfg: js=%d store=%d del=%d scripts=%lu",
                                                    [readback preferences].javaScriptEnabled ? 1 : 0,
                                                    [readback websiteDataStore].isPersistent ? 1 : 0,
                                                    [_webView navigationDelegate] == self ? 1 : 0,
                                                    (unsigned long)[[readback userContentController] userScripts].count];

    _orderLabel = [self labelAt:CGRectMake(20, 410, 350, 30) text:@""];
    _titleLabel = [self labelAt:CGRectMake(20, 440, 350, 30) text:@""];
    _urlLabel = [self labelAt:CGRectMake(20, 470, 350, 30) text:@""];
    _jsLabel = [self labelAt:CGRectMake(20, 500, 350, 30) text:@""];
    _docTitleLabel = [self labelAt:CGRectMake(20, 530, 350, 30) text:@""];
    _offsetLabel = [self labelAt:CGRectMake(20, 560, 350, 30) text:@""];
    _progressLabel = [self labelAt:CGRectMake(20, 590, 350, 30) text:@""];

    [self buttonAt:CGRectMake(15, 640, 70, 44) title:@"Eval" action:@selector(evalTapped:)];
    [self buttonAt:CGRectMake(90, 640, 70, 44) title:@"Scroll" action:@selector(scrollTapped:)];
    [self buttonAt:CGRectMake(165, 640, 70, 44) title:@"Data" action:@selector(dataTapped:)];
    [self buttonAt:CGRectMake(240, 640, 70, 44) title:@"Fail" action:@selector(failTapped:)];
    [self buttonAt:CGRectMake(315, 640, 70, 44) title:@"Reload" action:@selector(reloadTapped:)];

    [_webView loadHTMLString:kFixtureHTML baseURL:nil];
}

@end

@interface WebViewAppDelegate : NSObject {
@public
    UIWindow *_window;
}
@end

@implementation WebViewAppDelegate
- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
    _window = [[UIWindow alloc] initWithFrame:[[UIScreen mainScreen] bounds]];
    WebViewController *controller = [[WebViewController alloc] init];
    _window.rootViewController = controller;
    [_window makeKeyAndVisible];
    return YES;
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil,
                             NSStringFromClass([WebViewAppDelegate class]));
}
