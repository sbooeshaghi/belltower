// Run on macOS with deploy/desktop/test-navigation. Real WebKit navigation and
// the bundled home UI, with two in-memory host responses and no network or account.
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#define main desktop_application_main
#import "main.m"
#undef main

static NSString *const A = @"11111111-1111-4111-8111-111111111111",
                       *const B = @"22222222-2222-4222-8222-222222222222";
static NSString *const T1 = @"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1",
                       *const T2 = @"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2";
static NSString *const U1 = @"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";
static void check(BOOL ok, NSString *message) {
    if (!ok) {
        NSLog(@"FAIL %@", message);
        exit(1);
    }
}
static void until(BOOL (^predicate)(void), NSString *message) {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:12];
    while (!predicate() && deadline.timeIntervalSinceNow > 0)
        [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode
                               beforeDate:[NSDate dateWithTimeIntervalSinceNow:.02]];
    check(predicate(), message);
}
static id js(WKWebView *view, NSString *source, WKContentWorld *world) {
    __block BOOL done = NO;
    __block id value;
    [view evaluateJavaScript:source
                     inFrame:nil
              inContentWorld:world
           completionHandler:^(id result, NSError *error) {
               check(!error, [NSString stringWithFormat:@"%@: %@", source, error]);
               value = result;
               done = YES;
           }];
    until(
        ^BOOL {
            return done;
        },
        @"JavaScript did not complete");
    return value;
}

static NSUInteger documentLoads;
@interface FixtureView : WorkspaceWebView
@property(nonatomic, copy) NSString *html;
@property(nonatomic, copy) NSString *loginPath;
@end
@implementation FixtureView
- (WKNavigation *)loadRequest:(NSURLRequest *)request {
    documentLoads++;
    if ([request.URL.path hasPrefix:@"/connect/login/"]) {
        self.loginPath = request.URL.path;
        NSURL *root = request.URL.URLByDeletingLastPathComponent.URLByDeletingLastPathComponent;
        NSURL *host = [root URLByAppendingPathComponent:request.URL.lastPathComponent];
        return [self loadHTMLString:self.html baseURL:[host URLByAppendingPathComponent:@"workspace"]];
    }
    return [self loadHTMLString:self.html baseURL:request.URL];
}
@end
@interface TestDesktop : Desktop
@end
@implementation TestDesktop
- (WorkspaceWebView *)makeWorkspaceView {
    FixtureView *view = [[FixtureView alloc] initWithFrame:self.content.bounds configuration:self.remoteConfiguration];
    view.html = [self resourceText:@"macos/navigation_fixture.html"];
    return view;
}
- (WorkspaceWebView *)viewForURL:(NSURL *)url {
    WorkspaceWebView *view = [self makeWorkspaceView];
    view.device = [self.directory isDeviceURL:url];
    return view;
}
- (void)command:(NSString *)action {
} // No Docker or host enrollment in the navigation test.
- (void)checkJoinedAccount {} // Fixture identity is returned by the simulated router document.
@end

int main(int argc, const char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        NSString *base = [NSString stringWithUTF8String:argv[1]];
        NSString *suite = [@"org.belltower.navigation-test." stringByAppendingString:NSUUID.UUID.UUIDString];
        NSUserDefaults *prefs = [[NSUserDefaults alloc] initWithSuiteName:suite];
        TestDesktop *app = [TestDesktop new];
        app.origin = @"https://router.example";
        app.directory = [[WorkspaceDirectory alloc] initWithOrigin:app.origin defaults:prefs];
        app.navigationWorld = [WKContentWorld worldWithName:@"Belltower workspace navigation"];
        app.resources = [NSURL fileURLWithPath:base isDirectory:YES];
        app.homeFile = [app.resources URLByAppendingPathComponent:@"home/index.html"];
        app.railStyle = [app resourceText:@"home/rail.css"];
        app.workspaceScript = [app resourceText:@"macos/workspace.js"];
        app.bar = [NSStackView new];
        app.content = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 900, 640)];
        app.window = [[NSWindow alloc] initWithContentRect:app.content.frame
                                                 styleMask:NSWindowStyleMaskTitled
                                                   backing:NSBackingStoreBuffered
                                                     defer:NO];
        app.window.contentView = app.content;
        [app.window orderBack:nil];
        WKWebViewConfiguration *local = [WKWebViewConfiguration new];
        local.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        [local.userContentController addScriptMessageHandler:app name:@"desktop"];
        app.home = [[WKWebView alloc] initWithFrame:app.content.bounds configuration:local];
        app.home.navigationDelegate = app;
        WKWebViewConfiguration *remote = [WKWebViewConfiguration new];
        remote.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        [remote.userContentController
            addUserScript:[[WKUserScript alloc] initWithSource:[app resourceText:@"home/rail.js"]
                                                 injectionTime:WKUserScriptInjectionTimeAtDocumentEnd
                                              forMainFrameOnly:YES
                                                inContentWorld:app.navigationWorld]];
        [remote.userContentController addScriptMessageHandler:app
                                                 contentWorld:app.navigationWorld
                                                         name:@"workspaceNavigation"];
        app.remoteConfiguration = remote;
        [app useWorkspaceView:[app makeWorkspaceView]];
        [app.home loadFileURL:app.homeFile
            allowingReadAccessToURL:app.homeFile.URLByDeletingLastPathComponent];
        [app showHome:nil];
        until(
            ^BOOL {
                return !app.home.loading && app.home.URL.isFileURL;
            },
            @"home load");
        WKContentWorld *page = WKContentWorld.pageWorld;
        check([js(app.home, @"document.getElementById('new-workspace').textContent.includes('New workspace')",
                  page) boolValue],
              @"New workspace on home");
        js(app.home, @"document.getElementById('join-workspace').click()", page);
        NSString *pin = [@"" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
        NSString *route = [NSString stringWithFormat:@"%@/connect/%@/workspace", app.origin, pin];
        NSString *keyA = [route stringByAppendingFormat:@"?space=%@", A],
                 *keyB = [route stringByAppendingFormat:@"?space=%@", B];
        js(app.home,
           [NSString stringWithFormat:@"document.getElementById('link').value='%@';document.getElementById('"
                                      @"join-form').requestSubmit()",
                                      keyA],
           page);
        until(
            ^BOOL {
                return [app.activeKey isEqual:keyA] && app.directory.entries.count == 2;
            },
            @"joined host directory and real owner names");
        check([app.directory.entries[0][@"ownerName"] isEqual:@"You"] &&
                  [app.directory.entries[1][@"ownerName"] isEqual:@"Lior"],
              @"owners");
        [app showHome:nil];
        NSURLComponents *ownerLink = [NSURLComponents componentsWithString:route];
        ownerLink.scheme = @"belltower";
        [app application:NSApp openURLs:@[ownerLink.URL]];
        until(^BOOL {
            return !app.onHome && !app.web.loading && [app.activeKey isEqual:keyA] &&
                app.content.subviews.lastObject == app.web && [app.web.URL.host isEqual:ownerLink.host];
        }, @"headless owner's app link opens the routed workspace directly");
        WorkspaceWebView *pageA = app.web;
        js(app.web, [NSString stringWithFormat:@"openChat('%@');document.getElementById('draft').value='unsent note';localStorage.holdSpace='%@'", T2, B], page);
        until(
            ^BOOL {
                return [parameter([app.directory entryURL:keyA], @"task") isEqual:T2];
            },
            @"WebKit recorded an in-page chat selection");
        check([js(app.web,
                  @"!window.webkit?.messageHandlers?.desktop && "
                  @"!window.webkit?.messageHandlers?.workspaceNavigation && "
                  @"!document.querySelector('[data-key]')",
                  page) boolValue],
              @"routed page cannot access native controls or the private rail");
        void (^rail)(NSString *) = ^(NSString *key) {
            // Same isolated-world message emitted by a trusted click in the rail.
            js((WKWebView *)app.content.subviews.lastObject,
               [NSString stringWithFormat:@"void "
                                          @"webkit.messageHandlers.workspaceNavigation.postMessage({action:'"
                                          @"switch',value:'%@'})",
                                          key],
               app.navigationWorld);
        };
        NSUInteger beforeSwitch = documentLoads;
        rail(keyB);
        until(
            ^BOOL {
                return [app.activeKey isEqual:keyB];
            },
            @"rail switched to the other workspace");
        check(app.content.subviews.lastObject == pageA && app.bar.hidden, @"original workspace stays visible during a cold connection");
        js(app.web, @"localStorage.removeItem('holdSpace');document.getElementById('app').hidden=false", page);
        until(^BOOL { return app.content.subviews.lastObject == app.web; }, @"connected workspace appears");
        check(documentLoads == beforeSwitch+1, @"first visit loads one document");
        js(app.web, [NSString stringWithFormat:@"openChat('%@')", U1], page);
        until(
            ^BOOL {
                return [parameter([app.directory entryURL:keyB], @"task") isEqual:U1];
            },
            @"second workspace chat saved");
        rail(keyA);
        until(
            ^BOOL {
                return [app.activeKey isEqual:keyA] && app.content.subviews.lastObject == pageA && [parameter(app.web.URL, @"task") isEqual:T2];
            },
            @"rail reopened the exact earlier chat");
        check(documentLoads == beforeSwitch+1 && [js(app.web, @"document.getElementById('draft').value", page) isEqual:@"unsent note"],
              @"returning reuses the authenticated document and preserves the unsent draft");
        js(app.web, @"void webkit.messageHandlers.workspaceNavigation.postMessage({action:'home',value:''})",
           app.navigationWorld);
        until(
            ^BOOL {
                return app.onHome;
            },
            @"B opened home");
        check([js(app.home, @"document.querySelector('.workspace-row strong').textContent", page)
                  isEqual:@"Proof workshop"],
              @"home sorted by recency");
        WorkspaceDirectory *again = [[WorkspaceDirectory alloc] initWithOrigin:app.origin defaults:prefs];
        check([parameter([again entryURL:keyA], @"task") isEqual:T2] &&
                  [parameter([again entryURL:keyB], @"task") isEqual:U1],
              @"both chat choices survive relaunch");
        check([again.entries[0][@"key"] isEqual:keyA] && [again.entries[1][@"key"] isEqual:keyB],
              @"rail positions remain stable");
        [app switchWorkspace:keyA];
        until(^BOOL { return !app.onHome && app.content.subviews.lastObject == pageA; }, @"Home resumes the live workspace");
        check(documentLoads == beforeSwitch+1, @"Home to the same chat does not reload");
        [app switchWorkspace:keyB];
        [app switchWorkspace:keyA];
        until(^BOOL { return !app.openingKey && [app.activeKey isEqual:keyA]; }, @"last rail click wins");
        check(documentLoads == beforeSwitch+1, @"warm rail switches do not reload");
        check(![js(pageA, @"document.getElementById('workspace').inert", page) boolValue],
              @"resumed chat accepts input");
        js(pageA, [NSString stringWithFormat:@"localStorage.revokedSpace='%@'", B], page);
        [app switchWorkspace:keyB];
        until(^BOOL { return app.onHome && !app.openingKey && app.directory.entries.count == 1; },
              @"a workspace with revoked membership is not displayed or offered again");
        check(![app.directory entryURL:keyB], @"revoked workspace removed from directory");
        js(app.web, @"localStorage.removeItem('revokedSpace')", page);
        [app showHome:nil];
        [app.directory visit:keyA task:@"00000000-0000-4000-8000-000000000000" peer:nil];
        [app switchWorkspace:keyA];
        until(
            ^BOOL {
                return !app.onHome && [app.activeKey isEqual:keyA] && [parameter(app.web.URL, @"task") isEqual:T1];
            },
            @"deleted chat falls back to a visible chat in the same workspace");
        [app showHome:nil];
        NSString *hostRoute = [route stringByReplacingOccurrencesOfString:pin withString:
            [@"" stringByPaddingToLength:64 withString:@"c" startingAtIndex:0]];
        app.state = [NSURL fileURLWithPath:[NSTemporaryDirectory() stringByAppendingPathComponent:suite]];
        [NSFileManager.defaultManager createDirectoryAtURL:app.state withIntermediateDirectories:YES attributes:nil error:NULL];
        [@"{\"token\":\"0000000000000000000000000000000000000000000\"}" writeToURL:
            [app.state URLByAppendingPathComponent:@"desktop-device.json"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
        app.host = @{@"stage" : @"local", @"workspace" : hostRoute, @"local":@"https://127.0.0.1:17427/workspace"};
        [app publish:app.host];
        js(app.home,
           @"document.getElementById('new-workspace').click();document.getElementById('name').value='New "
           @"proof';document.getElementById('create-form').requestSubmit()",
           page);
        until(
            ^BOOL {
                return [app.directory.entries.firstObject[@"name"] isEqual:@"New proof"] &&
                       [app.activeKey hasSuffix:@"33333333-3333-4333-8333-333333333333"];
            },
            @"New workspace created and opened the named workspace");
        check([js(app.web, @"localStorage.createCalls", page) isEqual:@"1"], @"one create request");
        check([app.web.URL.host isEqual:@"127.0.0.1"] && [app.directory.entries.firstObject[@"device"] boolValue],
              @"New workspace used the local host and device directory");
        [app switchWorkspace:keyA];
        until(^BOOL { return [app.activeKey isEqual:keyA] && !app.openingKey; }, @"returned to joined workspace");
        js(app.web, @"window.fetch=async()=>new Response(null,{status:401});void 0", page);
        [app showHome:nil];
        until(^BOOL { return app.needsSignIn && app.directory.entries.count == 1; }, @"expired sign-in retains local workspace");
        check([js(app.home, @"document.getElementById('previous').textContent", page)
                  isEqual:@"Sign in with ORCID"], @"Home offers sign-in when the desktop session expires");
        js(app.home, @"document.getElementById('previous').click()", page);
        until(^BOOL { return ((FixtureView *)app.web).loginPath && app.onHome && !app.needsSignIn && app.directory.entries.count; },
              @"sign-in from Home returns to the populated directory");
        check([((FixtureView *)app.web).loginPath isEqual:[@"/connect/login/" stringByAppendingString:pin]], @"login used the selected host");
        js(app.web, @"localStorage.account='visitor'", page);
        [app switchWorkspace:keyA];
        until(^BOOL { return app.onHome && !app.openingKey && app.directory.entries.count == 1; },
              @"changing the router account cannot reveal a retained conversation");
        [app.directory reconcile:@{@"subject" : @"person-b", @"spaces" : @[]} at:[NSURL URLWithString:route]];
        check(app.directory.entries.count == 1, @"another account still has device access");
        [app.directory useAccount:@"person-a"];
        [again signOut];
        check(again.entries.count == 1 && [again.entries[0][@"device"] boolValue], @"sign-out keeps local navigation");
        [NSFileManager.defaultManager removeItemAtURL:app.state error:NULL];
        [prefs removePersistentDomainForName:suite];
        puts("PASS: A → B → A used one first-visit document load. Warm rail and Home returns used zero. "
             "Chat, draft, revoked access, sign-in, first-host creation, invitations and relaunch passed.");
    }
    return 0;
}
