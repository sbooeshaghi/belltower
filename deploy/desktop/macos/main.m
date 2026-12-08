#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>

// Only the bundled home page has a native bridge. Routed workspaces get a separate web view.
@interface Desktop : NSObject <NSApplicationDelegate, NSWindowDelegate, WKScriptMessageHandler,
                               WKNavigationDelegate, WKUIDelegate, WKDownloadDelegate>
@property(nonatomic, strong) NSWindow *window;
@property(nonatomic, strong) NSView *content;
@property(nonatomic, strong) WKWebView *home, *web;
@property(nonatomic, strong) NSButton *back, *browser;
@property(nonatomic, strong) NSURL *resources, *state, *homeFile, *pendingURL;
@property(nonatomic, copy) NSDictionary *host;
@property(nonatomic, copy) NSString *origin;
@property(nonatomic, strong) NSURL *settingsAfterSignIn;
@property(nonatomic) BOOL busy, waitingForHost, onHome, checking;
@end

static BOOL match(NSString *text, NSString *pattern) {
    return text && [text rangeOfString:pattern options:NSRegularExpressionSearch].location != NSNotFound;
}

@implementation Desktop
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    self.resources = NSBundle.mainBundle.resourceURL;
    NSData *manifest =
        [NSData dataWithContentsOfURL:[self.resources URLByAppendingPathComponent:@"runtime.json"]];
    self.origin = [NSJSONSerialization JSONObjectWithData:manifest options:0 error:NULL][@"origin"];
    NSURL *support = [NSFileManager.defaultManager URLsForDirectory:NSApplicationSupportDirectory
                                                          inDomains:NSUserDomainMask]
                         .firstObject;
    self.state = [support URLByAppendingPathComponent:@"OpenSci/WorkspaceHost" isDirectory:YES];
    self.homeFile = [self.resources URLByAppendingPathComponent:@"home/index.html"];
    self.window =
        [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 1080, 740)
                                    styleMask:(NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                               NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable)
                                      backing:NSBackingStoreBuffered
                                        defer:NO];
    self.window.title = @"Belltower";
    self.window.minSize = NSMakeSize(540, 480);
    self.window.delegate = self;
    [self.window setFrameAutosaveName:@"BelltowerDesktopWindow"];
    [self.window center];
    NSView *root = self.window.contentView;
    NSStackView *bar = [NSStackView new];
    bar.spacing = 8;
    bar.edgeInsets = NSEdgeInsetsMake(7, 12, 7, 12);
    bar.orientation = NSUserInterfaceLayoutOrientationHorizontal;
    [bar addArrangedSubview:[NSButton buttonWithTitle:@"Workspaces" target:self action:@selector(showHome:)]];
    self.back = [NSButton buttonWithTitle:@"Back" target:self action:@selector(goBack:)];
    [bar addArrangedSubview:self.back];
    self.browser = [NSButton buttonWithTitle:@"Open in Browser" target:self action:@selector(inBrowser:)];
    [bar addArrangedSubview:self.browser];
    self.content = [NSView new];
    for (NSView *v in @[ bar, self.content ]) {
        v.translatesAutoresizingMaskIntoConstraints = NO;
        [root addSubview:v];
    }
    [NSLayoutConstraint activateConstraints:@[
        [bar.topAnchor constraintEqualToAnchor:root.topAnchor],
        [bar.leadingAnchor constraintEqualToAnchor:root.leadingAnchor],
        [bar.trailingAnchor constraintLessThanOrEqualToAnchor:root.trailingAnchor],
        [self.content.topAnchor constraintEqualToAnchor:bar.bottomAnchor],
        [self.content.leadingAnchor constraintEqualToAnchor:root.leadingAnchor],
        [self.content.trailingAnchor constraintEqualToAnchor:root.trailingAnchor],
        [self.content.bottomAnchor constraintEqualToAnchor:root.bottomAnchor]
    ]];
    WKWebViewConfiguration *local = [WKWebViewConfiguration new];
    local.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    [local.userContentController addScriptMessageHandler:self name:@"desktop"];
    self.home = [[WKWebView alloc] initWithFrame:NSZeroRect configuration:local];
    self.home.navigationDelegate = self;
    WKWebViewConfiguration *remote = [WKWebViewConfiguration new];
    remote.applicationNameForUserAgent = @"BelltowerDesktop/1";
    self.web = [[WKWebView alloc] initWithFrame:NSZeroRect configuration:remote];
    self.web.navigationDelegate = self;
    self.web.UIDelegate = self;
    [self.home loadFileURL:self.homeFile
        allowingReadAccessToURL:self.homeFile.URLByDeletingLastPathComponent];
    [self showHome:nil];
    [self.window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [NSTimer scheduledTimerWithTimeInterval:3
                                    repeats:YES
                                      block:^(NSTimer *timer) {
                                        if (self.onHome || self.waitingForHost)
                                            [self refresh];
                                      }];
    if (self.pendingURL) {
        NSURL *u = self.pendingURL;
        self.pendingURL = nil;
        [self join:u.absoluteString];
    }
}
- (void)display:(WKWebView *)view {
    for (NSView *v in self.content.subviews.copy)
        [v removeFromSuperview];
    view.frame = self.content.bounds;
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [self.content addSubview:view];
    self.onHome = (view == self.home);
    self.back.hidden = self.browser.hidden = self.onHome;
}
- (void)showHome:(id)sender {
    [self display:self.home];
    [self refresh];
}
- (void)goBack:(id)sender {
    if (self.web.canGoBack)
        [self.web goBack];
    else
        [self showHome:nil];
}
- (NSURL *)workspace:(NSString *)input {
    if (!input.length)
        return nil;
    NSURLComponents *c = [NSURLComponents componentsWithString:input];
    if ([c.scheme.lowercaseString isEqual:@"belltower"])
        c.scheme = @"https";
    NSURLComponents *router = [NSURLComponents componentsWithString:self.origin];
    if (![c.scheme.lowercaseString isEqual:@"https"] ||
        ![c.host.lowercaseString isEqual:router.host.lowercaseString] || c.user || c.password || c.port ||
        !match(c.percentEncodedPath, @"^/connect/[0-9a-f]{64}/workspace$"))
        return nil;
    return c.URL;
}
- (NSURL *)cleanLink:(NSURL *)url {
    NSURLComponents *c = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO];
    c.fragment = nil;
    NSMutableArray *keep = [NSMutableArray array];
    for (NSURLQueryItem *item in c.queryItems)
        if ([@[ @"space", @"task" ] containsObject:item.name] && match(item.value, @"^[0-9a-f-]{36}$"))
            [keep addObject:item];
    c.queryItems = keep.count ? keep : nil;
    return c.URL;
}
- (void)openWeb:(NSURL *)url {
    if (!url)
        return;
    self.settingsAfterSignIn = [url.fragment isEqual:@"settings/models"] ? url : nil;
    [self display:self.web];
    [self.web loadRequest:[NSURLRequest requestWithURL:url]];
}
- (void)join:(NSString *)text {
    NSURL *url = [self workspace:text];
    if (!url) {
        [self showHome:nil];
        [self.home
            evaluateJavaScript:@"window.joinError('Paste an OpenSci workspace invitation or chat link.')"
             completionHandler:nil];
        return;
    }
    self.waitingForHost = NO;
    [self openWeb:url];
}
- (void)application:(NSApplication *)app openURLs:(NSArray<NSURL *> *)urls {
    NSURL *u = urls.firstObject;
    if (!self.home)
        self.pendingURL = u;
    else
        [self join:u.absoluteString];
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    if (!visible)
        [self.window makeKeyAndOrderFront:nil];
    return YES;
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)app {
    return YES;
}
- (void)inBrowser:(id)sender {
    NSURL *u = [self workspace:self.web.URL.absoluteString];
    if (u)
        [NSWorkspace.sharedWorkspace openURL:u];
}
- (void)publish:(NSDictionary *)state {
    self.host = state;
    NSMutableDictionary *info = [state mutableCopy];
    info[@"recent"] = @([NSUserDefaults.standardUserDefaults stringForKey:@"lastWorkspace"] != nil);
    [self.home callAsyncJavaScript:@"window.showHost(info)"
                         arguments:@{@"info" : info}
                           inFrame:nil
                    inContentWorld:WKContentWorld.pageWorld
                 completionHandler:nil];
    NSString *stage = state[@"stage"];
    if (self.waitingForHost && [@[ @"online", @"external" ] containsObject:stage]) {
        self.waitingForHost = NO;
        [self openWeb:[self workspace:state[@"workspace"]]];
    }
}
- (void)command:(NSString *)action {
    BOOL poll = [action isEqual:@"status"];
    if (self.busy || (poll && self.checking))
        return;
    if (poll)
        self.checking = YES;
    else {
        self.busy = YES;
        if ([action isEqual:@"start"]) {
            self.waitingForHost = YES;
            [self publish:@{@"stage" : @"preparing"}];
        }
    }
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
      NSTask *task = [NSTask new];
      task.executableURL = [self.resources URLByAppendingPathComponent:@"desktop-host"];
      task.arguments = @[ action, self.resources.path, self.state.path ];
      NSMutableDictionary *env = [NSProcessInfo.processInfo.environment mutableCopy];
      env[@"PATH"] = [NSString stringWithFormat:@"/Applications/Docker.app/Contents/Resources/bin:/opt/"
                                                @"homebrew/bin:/usr/local/bin:%@/.docker/bin:%@",
                                                NSHomeDirectory(), env[@"PATH"] ?: @"/usr/bin:/bin"];
      task.environment = env;
      NSPipe *pipe = [NSPipe pipe];
      task.standardOutput = pipe;
      task.standardError = [NSFileHandle fileHandleWithNullDevice];
      NSError *error = nil;
      NSDictionary *result = nil;
      if ([task launchAndReturnError:&error]) {
          NSData *out = [pipe.fileHandleForReading readDataToEndOfFile];
          [task waitUntilExit];
          if (out.length)
              result = [NSJSONSerialization JSONObjectWithData:out options:0 error:NULL];
      }
      if (![result isKindOfClass:NSDictionary.class])
          result = @{
              @"stage" : @"error",
              @"message" : error.localizedDescription ?: @"Could not read the host status."
          };
      dispatch_async(dispatch_get_main_queue(), ^{
        if (poll) {
            self.checking = NO;
            if (self.busy)
                return;
        } else
            self.busy = NO;
        [self publish:result];
      });
    });
}
- (void)refresh {
    if (self.home && !self.busy)
        [self command:@"status"];
}
- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)m {
    if (m.webView != self.home || !m.frameInfo.mainFrame ||
        ![m.frameInfo.request.URL.path isEqual:self.homeFile.path] ||
        ![m.body isKindOfClass:NSDictionary.class])
        return;
    NSString *action = m.body[@"action"], *value = m.body[@"value"];
    if (![action isKindOfClass:NSString.class] || ![value isKindOfClass:NSString.class])
        return;
    if ([action isEqual:@"ready"]) {
        [self refresh];
        return;
    }
    if ([action isEqual:@"join"]) {
        [self join:value];
        return;
    }
    if ([action isEqual:@"recent"]) {
        [self join:[NSUserDefaults.standardUserDefaults stringForKey:@"lastWorkspace"]];
        return;
    }
    if ([action isEqual:@"start"]) {
        [self command:@"start"];
        return;
    }
    if ([action isEqual:@"stop"] && [self.host[@"managed"] boolValue]) {
        NSAlert *a = [NSAlert new];
        a.messageText = @"Stop hosting on this Mac?";
        a.informativeText =
            @"Collaborators will disconnect. The workspace files and chat history stay on this Mac.";
        [a addButtonWithTitle:@"Keep hosting"];
        [a addButtonWithTitle:@"Stop hosting"];
        if ([a runModal] == NSAlertSecondButtonReturn) {
            self.waitingForHost = NO;
            [self command:@"stop"];
        }
        return;
    }
    if ([action isEqual:@"engine"]) {
        NSURL *app = [NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:@"com.docker.docker"];
        [NSWorkspace.sharedWorkspace
            openURL:app
                        ?: [NSURL
                               URLWithString:@"https://docs.docker.com/desktop/setup/install/mac-install/"]];
        return;
    }
    if ([action isEqual:@"log"]) {
        NSURL *log = [self.state URLByAppendingPathComponent:@"desktop-setup.log"];
        if ([NSFileManager.defaultManager fileExistsAtPath:log.path])
            [NSWorkspace.sharedWorkspace openURL:log];
        return;
    }
    if ([action isEqual:@"approve"]) {
        NSURL *url = [NSURL URLWithString:self.host[@"approval"] ?: @""];
        if ([url.host.lowercaseString isEqual:[NSURL URLWithString:self.origin].host] &&
            [url.scheme isEqual:@"https"] && !url.user && !url.password && !url.port &&
            [url.path isEqual:@"/connect/desktop"]) {
            self.waitingForHost = YES;
            [self openWeb:url];
        }
        return;
    }
    if ([action isEqual:@"open"] || [action isEqual:@"keys"]) {
        NSURL *url = [self workspace:self.host[@"workspace"] ?: @""];
        if (url && [action isEqual:@"keys"]) {
            NSURLComponents *c = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO];
            c.fragment = @"settings/models";
            url = c.URL;
        }
        [self openWeb:url];
    }
}
- (void)webView:(WKWebView *)v
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))answer {
    NSURL *u = action.request.URL;
    if (v == self.home) {
        answer(u.isFileURL && [u.path isEqual:self.homeFile.path] ? WKNavigationActionPolicyAllow
                                                                  : WKNavigationActionPolicyCancel);
        return;
    }
    if (self.settingsAfterSignIn && action.targetFrame.mainFrame && !u.fragment.length &&
        [u.path isEqual:self.settingsAfterSignIn.path] && [u.host isEqual:self.settingsAfterSignIn.host] &&
        [u.scheme isEqual:@"https"] && !u.user && !u.password && !u.port) {
        NSURL *settings = self.settingsAfterSignIn;
        self.settingsAfterSignIn = nil;
        answer(WKNavigationActionPolicyCancel);
        [v loadRequest:[NSURLRequest requestWithURL:settings]];
        return;
    }
    if ([u.scheme isEqual:@"blob"]) {
        answer(action.shouldPerformDownload ? WKNavigationActionPolicyDownload
                                            : WKNavigationActionPolicyAllow);
        return;
    }
    NSString *host = u.host.lowercaseString;
    BOOL ours = [host isEqual:[NSURL URLWithString:self.origin].host];
    BOOL orcid = [host isEqual:@"orcid.org"] || [host hasSuffix:@".orcid.org"];
    if ([u.scheme isEqual:@"https"] && !u.user && !u.password && !u.port && (ours || orcid)) {
        if (!action.targetFrame) {
            answer(WKNavigationActionPolicyCancel);
            [v loadRequest:action.request];
        } else
            answer(action.shouldPerformDownload ? WKNavigationActionPolicyDownload
                                                : WKNavigationActionPolicyAllow);
        return;
    }
    answer(WKNavigationActionPolicyCancel);
    if (action.navigationType == WKNavigationTypeLinkActivated && [u.scheme isEqual:@"https"])
        [NSWorkspace.sharedWorkspace openURL:u];
}
- (void)webView:(WKWebView *)v didFinishNavigation:(WKNavigation *)nav {
    if (v != self.web)
        return;
    NSURL *u = [self workspace:v.URL.absoluteString];
    self.browser.enabled = (u != nil);
    self.back.enabled = YES;
    if (u && !u.fragment.length)
        [NSUserDefaults.standardUserDefaults setObject:[self cleanLink:u].absoluteString
                                                forKey:@"lastWorkspace"];
}
- (void)webView:(WKWebView *)v didFailProvisionalNavigation:(WKNavigation *)n withError:(NSError *)e {
    if (v != self.web || e.code == NSURLErrorCancelled)
        return;
    [self showHome:nil];
    [self.home callAsyncJavaScript:@"window.joinError(message)"
                         arguments:@{@"message" : e.localizedDescription}
                           inFrame:nil
                    inContentWorld:WKContentWorld.pageWorld
                 completionHandler:nil];
}
- (void)webView:(WKWebView *)v
     navigationAction:(WKNavigationAction *)action
    didBecomeDownload:(WKDownload *)download {
    download.delegate = self;
}
- (void)webView:(WKWebView *)v
    navigationResponse:(WKNavigationResponse *)response
     didBecomeDownload:(WKDownload *)download {
    download.delegate = self;
}
- (void)webView:(WKWebView *)v
    decidePolicyForNavigationResponse:(WKNavigationResponse *)response
                      decisionHandler:(void (^)(WKNavigationResponsePolicy))answer {
    answer(v == self.web && !response.canShowMIMEType ? WKNavigationResponsePolicyDownload
                                                      : WKNavigationResponsePolicyAllow);
}
- (void)webView:(WKWebView *)view
    runJavaScriptConfirmPanelWithMessage:(NSString *)message
                        initiatedByFrame:(WKFrameInfo *)frame
                       completionHandler:(void (^)(BOOL))reply {
    NSAlert *alert = [NSAlert new];
    alert.messageText = frame.securityOrigin.host;
    alert.informativeText = message;
    [alert addButtonWithTitle:@"Cancel"];
    [alert addButtonWithTitle:@"Continue"];
    [alert beginSheetModalForWindow:self.window
                  completionHandler:^(NSModalResponse response) {
                    reply(response == NSAlertSecondButtonReturn);
                  }];
}
- (void)download:(WKDownload *)download
    decideDestinationUsingResponse:(NSURLResponse *)r
                 suggestedFilename:(NSString *)name
                 completionHandler:(void (^)(NSURL *))finish {
    NSSavePanel *panel = NSSavePanel.savePanel;
    panel.nameFieldStringValue = name.lastPathComponent;
    [panel beginSheetModalForWindow:self.window
                  completionHandler:^(NSModalResponse result) {
                    finish(result == NSModalResponseOK ? panel.URL : nil);
                  }];
}
- (void)webView:(WKWebView *)v
    runOpenPanelWithParameters:(WKOpenPanelParameters *)params
              initiatedByFrame:(WKFrameInfo *)frame
             completionHandler:(void (^)(NSArray<NSURL *> *))finish {
    NSOpenPanel *panel = NSOpenPanel.openPanel;
    panel.allowsMultipleSelection = params.allowsMultipleSelection;
    panel.canChooseDirectories = params.allowsDirectories;
    [panel beginSheetModalForWindow:self.window
                  completionHandler:^(NSModalResponse result) {
                    finish(result == NSModalResponseOK ? panel.URLs : nil);
                  }];
}
@end

int main(int argc, const char **argv) {
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        __attribute__((objc_precise_lifetime)) Desktop *delegate = [Desktop new];
        app.delegate = delegate;
        NSMenu *menu = [NSMenu new];
        NSMenuItem *item = [menu addItemWithTitle:@"Belltower" action:nil keyEquivalent:@""];
        NSMenu *appMenu = [NSMenu new];
        item.submenu = appMenu;
        [appMenu addItemWithTitle:@"Workspaces" action:@selector(showHome:) keyEquivalent:@"1"].target =
            delegate;
        [appMenu addItemWithTitle:@"Quit Belltower" action:@selector(terminate:) keyEquivalent:@"q"];
        NSMenuItem *edit = [menu addItemWithTitle:@"Edit" action:nil keyEquivalent:@""];
        edit.submenu = [[NSMenu alloc] initWithTitle:@"Edit"];
        for (NSArray *e in @[
                 @[ @"Undo", @"undo:", @"z" ], @[ @"Cut", @"cut:", @"x" ], @[ @"Copy", @"copy:", @"c" ],
                 @[ @"Paste", @"paste:", @"v" ], @[ @"Select All", @"selectAll:", @"a" ]
             ])
            [edit.submenu addItemWithTitle:e[0] action:NSSelectorFromString(e[1]) keyEquivalent:e[2]];
        app.mainMenu = menu;
        [app run];
        return 0;
    }
}
