#import <WebKit/WebKit.h>

typedef void (*Listener)(const void *, const char *, const char *);

@interface HerdrPage : WKWebView
@end

@implementation HerdrPage
- (void)openExternally:(id)sender {
  NSString *scheme = self.URL.scheme.lowercaseString;
  if ([scheme isEqual:@"https"] || [scheme isEqual:@"http"])
    [NSWorkspace.sharedWorkspace openURL:self.URL];
}
- (void)willOpenMenu:(NSMenu *)menu withEvent:(NSEvent *)event {
  [super willOpenMenu:menu withEvent:event];
  [menu addItem:[NSMenuItem separatorItem]];
  [menu addItemWithTitle:@"Open in system browser"
                  action:@selector(openExternally:)
           keyEquivalent:@""]
      .target = self;
}
@end

// Keep auxiliary browsing contexts alive and use the configuration provided
// by WebKit. Reissuing the navigation on the opener breaks OAuth postMessage.
@interface HerdrBrowser
    : NSObject <WKNavigationDelegate, WKUIDelegate, WKDownloadDelegate>
@property(nonatomic, strong) NSView *container;
@property(nonatomic, strong) NSMutableArray<WKWebView *> *pages;
@property(nonatomic, assign) Listener listener;
@property(nonatomic, assign) const void *context;
@end

@implementation HerdrBrowser
- (void)emit:(const char *)kind value:(NSString *)text {
  if (self.listener)
    self.listener(self.context, kind, text.UTF8String ?: "");
}
- (void)update {
  WKWebView *w = self.pages.lastObject;
  [self emit:"url" value:w.URL.absoluteString];
  [self emit:"title" value:w.title];
  [self emit:"depth" value:@(self.pages.count - 1).stringValue];
  [self emit:"load"
       value:@(w.loading + 2 * w.canGoBack + 4 * w.canGoForward).stringValue];
}
- (void)observeValueForKeyPath:(NSString *)path
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
  if (object == self.pages.lastObject)
    [self update];
}
- (NSArray *)keys {
  return @[ @"URL", @"title", @"loading", @"canGoBack", @"canGoForward" ];
}
- (WKWebView *)push:(WKWebViewConfiguration *)config {
  self.pages.lastObject.hidden = YES;
  WKWebView *w = [[HerdrPage alloc] initWithFrame:self.container.bounds
                                    configuration:config];
  w.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
  w.navigationDelegate = self;
  w.UIDelegate = self;
  [self.pages addObject:w];
  for (NSString *key in self.keys)
    [w addObserver:self forKeyPath:key options:0 context:nil];
  [self.container addSubview:w];
  [self update];
  return w;
}
- (void)removePage:(WKWebView *)page {
  for (NSString *key in self.keys)
    [page removeObserver:self forKeyPath:key];
  page.navigationDelegate = nil;
  page.UIDelegate = nil;
  [page stopLoading];
  [page removeFromSuperview];
  [self.pages removeObject:page];
}
- (WKWebView *)webView:(WKWebView *)web
    createWebViewWithConfiguration:(WKWebViewConfiguration *)config
               forNavigationAction:(WKNavigationAction *)action
                    windowFeatures:(WKWindowFeatures *)features {
  if (web != self.pages.lastObject)
    return nil;
  return [self push:config];
}
- (void)webViewDidClose:(WKWebView *)web {
  if (web == self.pages.firstObject || ![self.pages containsObject:web])
    return;
  [self removePage:web];
  self.pages.lastObject.hidden = NO;
  [self update];
}
- (void)webViewWebContentProcessDidTerminate:(WKWebView *)web {
  [self emit:"failure" value:@"WebKit stopped"];
}
- (void)webView:(WKWebView *)web
    didFailNavigation:(WKNavigation *)nav
            withError:(NSError *)error {
  if (web == self.pages.lastObject && error.code != NSURLErrorCancelled)
    [self emit:"error" value:error.localizedDescription];
}
- (void)webView:(WKWebView *)web
    didFailProvisionalNavigation:(WKNavigation *)nav
                       withError:(NSError *)error {
  [self webView:web didFailNavigation:nav withError:error];
}
- (void)webView:(WKWebView *)web
    runOpenPanelWithParameters:(WKOpenPanelParameters *)params
              initiatedByFrame:(WKFrameInfo *)frame
             completionHandler:(void (^)(NSArray<NSURL *> *))done {
  NSOpenPanel *panel = NSOpenPanel.openPanel;
  panel.allowsMultipleSelection = params.allowsMultipleSelection;
  panel.canChooseDirectories = params.allowsDirectories;
  [panel beginSheetModalForWindow:web.window
                completionHandler:^(NSModalResponse response) {
                  done(response == NSModalResponseOK ? panel.URLs : nil);
                }];
}
- (void)webView:(WKWebView *)web
    didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge
                    completionHandler:
                        (void (^)(NSURLSessionAuthChallengeDisposition,
                                  NSURLCredential *))done {
  NSURLProtectionSpace *space = challenge.protectionSpace;
  if (![space.authenticationMethod
          isEqual:NSURLAuthenticationMethodHTTPBasic] &&
      ![space.authenticationMethod
          isEqual:NSURLAuthenticationMethodHTTPDigest]) {
    done(NSURLSessionAuthChallengePerformDefaultHandling, nil);
    return;
  }
  NSAlert *alert = [NSAlert new];
  alert.messageText = [NSString stringWithFormat:@"Sign in to %@", space.host];
  [alert addButtonWithTitle:@"Sign in"];
  [alert addButtonWithTitle:@"Cancel"];
  NSTextField *name =
      [[NSTextField alloc] initWithFrame:NSMakeRect(0, 28, 260, 24)];
  NSTextField *pass =
      [[NSSecureTextField alloc] initWithFrame:NSMakeRect(0, 0, 260, 24)];
  NSView *fields = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 260, 52)];
  [fields addSubview:name];
  [fields addSubview:pass];
  alert.accessoryView = fields;
  alert.window.initialFirstResponder = name;
  [alert beginSheetModalForWindow:web.window
                completionHandler:^(NSModalResponse response) {
                  if (response == NSAlertFirstButtonReturn)
                    done(NSURLSessionAuthChallengeUseCredential,
                         [NSURLCredential
                             credentialWithUser:name.stringValue
                                       password:pass.stringValue
                                    persistence:
                                        NSURLCredentialPersistenceForSession]);
                  else
                    done(NSURLSessionAuthChallengeCancelAuthenticationChallenge,
                         nil);
                }];
}
- (void)webView:(WKWebView *)web
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))done {
  if ([action.request.URL isFileURL]) {
    done(WKNavigationActionPolicyCancel);
    return;
  }
  if (@available(macOS 11.3, *)) {
    if (action.shouldPerformDownload) {
      done(WKNavigationActionPolicyDownload);
      return;
    }
  }
  done(WKNavigationActionPolicyAllow);
}
- (void)webView:(WKWebView *)web
    decidePolicyForNavigationResponse:(WKNavigationResponse *)response
                      decisionHandler:
                          (void (^)(WKNavigationResponsePolicy))done {
  if (@available(macOS 11.3, *)) {
    NSString *disposition =
        [(NSHTTPURLResponse *)response.response
            isKindOfClass:NSHTTPURLResponse.class]
            ? [(NSHTTPURLResponse *)response.response
                  valueForHTTPHeaderField:@"Content-Disposition"]
            : nil;
    if (!response.canShowMIMEType ||
        [disposition.lowercaseString hasPrefix:@"attachment"]) {
      done(WKNavigationResponsePolicyDownload);
      return;
    }
  }
  done(WKNavigationResponsePolicyAllow);
}
- (void)webView:(WKWebView *)web
    navigationResponse:(WKNavigationResponse *)r
     didBecomeDownload:(WKDownload *)d API_AVAILABLE(macos(11.3)) {
  d.delegate = self;
}
- (void)webView:(WKWebView *)web
     navigationAction:(WKNavigationAction *)a
    didBecomeDownload:(WKDownload *)d API_AVAILABLE(macos(11.3)) {
  d.delegate = self;
}
- (void)download:(WKDownload *)download
    decideDestinationUsingResponse:(NSURLResponse *)response
                 suggestedFilename:(NSString *)filename
                 completionHandler:(void (^)(NSURL *))done
    API_AVAILABLE(macos(11.3)) {
  NSURL *root =
      [NSFileManager.defaultManager URLsForDirectory:NSDownloadsDirectory
                                           inDomains:NSUserDomainMask]
          .firstObject;
  NSString *name = filename.lastPathComponent;
  if (!name.length || [name hasPrefix:@"."]) {
    done(nil);
    return;
  }
  NSURL *dest = [root URLByAppendingPathComponent:name];
  if ([NSFileManager.defaultManager fileExistsAtPath:dest.path])
    dest = [root
        URLByAppendingPathComponent:[NSString
                                        stringWithFormat:@"%@-%@",
                                                         NSUUID.UUID.UUIDString,
                                                         name]];
  done(dest);
}
@end

void *herdr_wk_create(const char *profile, const void *context,
                      Listener listener) {
  WKWebViewConfiguration *config = [WKWebViewConfiguration new];
  if (*profile) {
    if (@available(macOS 14.0, *)) {
      NSUUID *identifier = [[NSUUID alloc] initWithUUIDString:@(profile)];
      config.websiteDataStore =
          [WKWebsiteDataStore dataStoreForIdentifier:identifier];
    } else
      return NULL;
  } else
    config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
  HerdrBrowser *browser = [HerdrBrowser new];
  browser.container = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 640, 480)];
  browser.pages = [NSMutableArray array];
  [browser push:config];
  browser.context = context;
  browser.listener = listener;
  return (__bridge_retained void *)browser;
}
void *herdr_wk_view(void *raw) {
  HerdrBrowser *browser = (__bridge HerdrBrowser *)raw;
  return (__bridge void *)browser.container;
}
void herdr_wk_command(void *raw, const char *json) {
  HerdrBrowser *browser = (__bridge HerdrBrowser *)raw;
  WKWebView *web = browser.pages.lastObject;
  NSArray *args = [NSJSONSerialization
      JSONObjectWithData:[@(json) dataUsingEncoding:NSUTF8StringEncoding]
                 options:0
                   error:nil];
  NSString *op = args.firstObject;
  if ([op isEqual:@"navigate"])
    [web loadRequest:[NSURLRequest
                         requestWithURL:[NSURL URLWithString:args[1]]]];
  else if ([op isEqual:@"back"])
    [web goBack];
  else if ([op isEqual:@"forward"])
    [web goForward];
  else if ([op isEqual:@"reload"])
    [web reload];
  else if ([op isEqual:@"stop"])
    [web stopLoading];
  else if ([op isEqual:@"closePopup"])
    [browser webViewDidClose:web];
  else if (@available(macOS 11, *)) {
    if ([op isEqual:@"zoom"])
      web.pageZoom = [args[1] doubleValue];
    else if ([op isEqual:@"find"]) {
      WKFindConfiguration *config = [WKFindConfiguration new];
      config.backwards = ![args[2] boolValue];
      config.wraps = YES;
      [web findString:args[1]
          withConfiguration:config
          completionHandler:^(WKFindResult *result){
          }];
    }
  }
}
void herdr_wk_destroy(void *raw) {
  HerdrBrowser *browser = (__bridge_transfer HerdrBrowser *)raw;
  browser.listener = NULL;
  while (browser.pages.count)
    [browser removePage:browser.pages.lastObject];
}
