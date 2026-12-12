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
    while (!predicate()) {
        check(deadline.timeIntervalSinceNow > 0, message);
        [NSRunLoop.currentRunLoop runMode:NSDefaultRunLoopMode
                               beforeDate:[NSDate dateWithTimeIntervalSinceNow:.02]];
    }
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
        if ([self.loginPath isEqual:@"/connect/login/account"])
            return [self loadHTMLString:@"<title>Account</title>" baseURL:host];
        return [self loadHTMLString:self.html baseURL:[host URLByAppendingPathComponent:@"workspace"]];
    }
    return [self loadHTMLString:self.html baseURL:request.URL];
}
@end
@interface TestDesktop : Desktop
@property(nonatomic, copy) NSString *account;
@property(nonatomic, copy) NSArray *hosts;
@property(nonatomic, copy) void (^pendingAccount)(NSDictionary *, NSInteger);
@property(nonatomic, copy) void (^pendingKeys)(NSDictionary *, NSInteger);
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
    check(!self.personal.superview, @"private chat must not start or poll the Docker host");
} // No Docker or host enrollment in the navigation test.
- (void)startPersonalServer:(NSURL *)program project:(NSURL *)project data:(NSURL *)data {
    check([project.lastPathComponent isEqual:@"Belltower"], @"a default project is supplied");
    [super startPersonalServer:program
                       project:[self.state URLByAppendingPathComponent:project.lastPathComponent]
                          data:data];
}
- (void)fetchJoinedAccount:(void (^)(NSDictionary *, NSInteger))reply {
    if (!self.account) self.pendingAccount = reply;
    else if (!self.account.length) reply(nil, 401);
    else reply(@{@"subject":self.account, @"hosts":self.hosts ?: @[]}, 200);
}
- (void)accountPath:(NSString *)path post:(NSDictionary *)post reply:(void (^)(NSDictionary *, NSInteger))reply {
    check([path isEqual:@"/connect/keys/list"] && !post, @"inventory is a read-only account request");
    self.pendingKeys = reply;
}
- (void)accountRequest:(BOOL)logout reply:(void (^)(NSDictionary *, NSInteger))reply {
    check(logout, @"Only the sign-out fixture can end this session");
    self.account = @"";
    reply(nil, 200);
}
@end

static TestDesktop *launch(NSString *base, NSUserDefaults *prefs, NSString *account) {
    @autoreleasepool {
        TestDesktop *app = [TestDesktop new];
        app.origin = @"https://router.example";
        app.account = account;
        app.directory = [[WorkspaceDirectory alloc] initWithOrigin:app.origin defaults:prefs];
        app.navigationWorld = [WKContentWorld worldWithName:@"Belltower workspace navigation"];
        app.resources = [NSURL fileURLWithPath:base isDirectory:YES];
        app.homeFile = [app.resources URLByAppendingPathComponent:@"home/index.html"];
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
        // Inspect the picker inside its own isolated world without opening it to the page.
        NSString *observePicker = @"const attach=Element.prototype.attachShadow;"
            @"Element.prototype.attachShadow=function(init){const root=attach.call(this,init);"
            @"if(this.id==='draft-destination')window.fixturePicker=root;"
            @"if(this.id==='chats')window.fixtureChats=root;return root}";
        [remote.userContentController addUserScript:[[WKUserScript alloc] initWithSource:observePicker
            injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES inContentWorld:app.navigationWorld]];
        [remote.userContentController
            addUserScript:[[WKUserScript alloc] initWithSource:[[app resourceText:@"../../crates/bt-web/src/workspace/chat-directory.mjs"]
                                                                stringByAppendingString:[app resourceText:@"macos/navigation.js"]]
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
        [app startChatHome:nil];
        until(
            ^BOOL {
                return !app.home.loading && app.home.URL.isFileURL;
            },
            @"home load");
        return app;
    }
}

static void checkPersonalLaunch(NSString *base, NSUserDefaults *prefs, NSString *bundle) {
    TestDesktop *app = launch(base, prefs, @"");
    NSString *profile = NSProcessInfo.processInfo.environment[@"BELLTOWER_CONFIG_DIR"];
    check(profile.length && [NSProcessInfo.processInfo.environment[@"BELLTOWER_AUTH_STORE"] isEqual:@"file"],
          @"the private app check needs disposable settings");
    app.resources = [[NSURL fileURLWithPath:bundle] URLByAppendingPathComponent:@"Contents/Resources"];
    app.state = [[NSURL fileURLWithPath:profile] URLByAppendingPathComponent:@"WorkspaceHost"];
    [app showPersonal:nil];
    WKContentWorld *page = WKContentWorld.pageWorld;
    until(^BOOL {
        return app.personalPort && !app.personal.loading &&
            [js(app.personal, @"!!document.getElementById('draft-input')?.getClientRects().length",page) boolValue];
    }, @"the packaged server opens a private composer in WebKit");
    check([js(app.personal, @"document.getElementById('draft-project').title.endsWith('/Belltower') && "
         "!document.querySelector('dialog[open]') && document.cookie === '' && "
         "!window.webkit.messageHandlers.desktop",page) boolValue], @"no invitation, setup gate or host bridge");
    js(app.personal, @"const first=document.getElementById('draft-input'); first.value='Private draft';"
        "first.dispatchEvent(new Event('input')); first.form.requestSubmit()",page);
    until(^BOOL { return [js(app.personal, @"!!document.querySelector('.connect-provider[open] input')",page) boolValue]; },
          @"first send offers a provider instead of hosting");
    js(app.personal, @"document.querySelector('.connect-provider .home-link').click();"
        "const picker=document.querySelector('#draft-destination').shadowRoot.querySelector('select');"
        "picker.value='directory';picker.dispatchEvent(new Event('change'))",page);
    until(^BOOL { return app.onHome && [js(app.home, @"!document.getElementById('directory-page').hidden",page) boolValue]; },
          @"remote destinations are opt-in");
    js(app.home, @"document.querySelector('#home-settings-nav .back').click()",page);
    until(^BOOL { return app.personal.superview && [js(app.personal, @"first.value",page) isEqual:@"Private draft"]; },
          @"return from remote options preserves the private draft");
    js(app.personal, @"document.getElementById('connect-search').click()", page);
    until(^BOOL { return [js(app.personal, @"!!document.querySelector('.connect-provider[open] input')",page) boolValue]; },
          @"optional web search can be configured independently");
    js(app.personal, @"const key=document.querySelector('.connect-provider input');"
        "key.value='fixture-search-key'; key.form.requestSubmit()", page);
    until(^BOOL { return [js(app.personal, @"!document.querySelector('dialog[open]') && "
        "document.getElementById('connect-search').textContent.includes('Exa') && first.value==='Private draft'",page) boolValue]; },
          @"WebKit can save a provider without opening a chat or dropping the draft");
    // Use the real private page with simulated router responses and a separate host document.
    app.resources = [NSURL fileURLWithPath:base isDirectory:YES];
    NSString *pin = [@"" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
    app.hosts = @[@{@"pin":pin, @"online":@YES, @"name":@"atlas"}];
    // Model an existing Linux release whose default entry is named Personal.
    [app.remoteConfiguration.userContentController addUserScript:[[WKUserScript alloc]
        initWithSource:@"localStorage.freshHost='1';localStorage.firstName='Personal'"
        injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES]];
    app.account = @"person-a";
    js(app.personal, @"document.querySelector('#settings-account [data-account-action]').click()",page);
    until(^BOOL { return app.personal.superview && [app.directory.accountSubject isEqual:@"person-a"]; },
          @"account sign-in returns to the private chat");
    js(app.personal, @"void fetch('/sessions',{method:'POST',headers:{'X-Belltower-Workspace':'1','Content-Type':'application/json'},"
                     "body:JSON.stringify({project_root:'',display_name:'Local observations',connection_id:'openai'})})"
                     ".then(()=>document.dispatchEvent(new Event('visibilitychange')))",page);
    until(^BOOL { return app.privateCatalog.count == 1; }, @"a real private session enters the directory");
    js(app.personal, @"const hostPicker=()=>document.querySelector('#draft-destination').shadowRoot.querySelector('select');"
                      "const pickAtlas=()=>{const s=hostPicker();s.value=[...s.options].find(o=>o.text.startsWith('atlas')).value;"
                      "s.dispatchEvent(new Event('change'))}; pickAtlas()",page);
    until(^BOOL { return app.web.superview && app.activeKey && app.web.shellReady &&
        [js(app.web, @"!!window.fixtureChats?.textContent.includes('Local observations') && "
                      "!!window.fixturePicker?.querySelector('option[value=private]')",app.navigationWorld) boolValue]; },
          @"a hosted chat keeps the local list and This Mac destination available");
    js(app.web, @"document.getElementById('chat-workspace-label').textContent='Personal'",page);
    until(^BOOL { return [js(app.web, @"document.getElementById('chat-workspace-label').textContent",page) isEqual:@"atlas"] &&
        [js(app.web, @"window.fixturePicker.querySelector('select').selectedOptions[0].text", app.navigationWorld) isEqual:@"atlas"]; },
          @"after a refresh the current chat and the picker both say atlas");
    check([js(app.web, @"!document.body.textContent.includes('Local observations') && !document.getElementById('chats').shadowRoot && "
                        "document.getElementById('draft-input').value===''",page) boolValue],
          @"the host page cannot read local titles or drafts");
    js(app.web, @"void webkit.messageHandlers.workspaceNavigation.postMessage({action:'conversation',value:'private',kind:'new'})",
       app.navigationWorld);
    until(^BOOL { return app.personal.superview && [js(app.personal, @"first.value==='Private draft' && "
        "document.querySelector('#chats').shadowRoot.textContent.includes('Lab notes') && "
        "document.getElementById('connect-search').textContent.includes('Exa')",page) boolValue]; },
          @"switching back restores both catalogs, draft and provider selection");
    NSString *atlasKey = app.directory.entries.firstObject[@"key"];
    NSUInteger loads = documentLoads;
    [app directoryAction:@{@"action":@"conversation",@"value":atlasKey,@"kind":@"chat",@"id":T2}];
    until(^BOOL { return app.web.superview && !app.openingKey && [parameter(app.web.URL, @"task") isEqual:T2]; },
          @"the requested Atlas row opens even when another chat comes first");
    [app showPersonal:nil];
    js(app.personal, @"pickAtlas()",page);
    until(^BOOL { return app.web.superview && app.activeKey && [app.web.URL.fragment isEqual:@"new-chat"] &&
        !parameter(app.web.URL,@"task"); },
          @"a second new chat can select the same remote host");
    check(documentLoads == loads, @"switching between a chat and a draft reuses the authenticated Atlas page");
    js(app.web, @"openChat('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1');sessionStorage.failDirectoryOnce='1'", page);
    [app showPersonal:nil];
    js(app.personal, @"pickAtlas()",page);
    until(^BOOL { return !app.openingKey && app.web.superview && [app.web.URL.fragment isEqual:@"new-chat"] &&
        !parameter(app.web.URL,@"task"); }, @"after a suspended connection a new chat stays a draft");
    check(documentLoads == loads + 1, @"a suspended connection retries once");
    js(app.web,[NSString stringWithFormat:@"void webkit.messageHandlers.workspaceNavigation.postMessage({action:'conversation',"
        "value:'private',kind:'chat',id:'%@'})",app.privateCatalog[0][@"id"]], app.navigationWorld);
    until(^BOOL { return app.personal.superview && [js(app.personal,@"location.search.includes('task=')",page) boolValue]; },
          @"a local row from the remote sidebar opens the local chat");
    js(app.personal, @"document.querySelector('#account-menu [data-account-action]').click()",page);
    until(^BOOL { return !app.directory.accountSubject && [js(app.personal,
        @"!document.querySelector('#chats').shadowRoot.textContent.includes('Lab notes') && "
          "document.querySelector('#chats').shadowRoot.querySelector('slot')!==null",page) boolValue]; },
          @"sign-out removes the remote list without losing private history");
    NSTask *server = app.personalServer;
    [app applicationWillTerminate:[NSNotification notificationWithName:NSApplicationWillTerminateNotification object:NSApp]];
    until(^BOOL { return !server.running; }, @"the private server exits with the app");
    [app.window orderOut:nil];
    NSLog(@"PASS private first launch and provider setup in WebKit");
}

static void checkPreparation(NSString *base, NSUserDefaults *prefs) {
    TestDesktop *app = launch(base, prefs, @"");
    NSString *pin = [@"" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
    NSURL *route = [NSURL URLWithString:[NSString stringWithFormat:@"%@/connect/%@/workspace",app.origin,pin]];
    [app.directory reconcile:@{@"subject":@"person-a", @"spaces":@[
        @{@"id":A, @"owner":@"person-a", @"name":@"Prior lab"},
        @{@"id":B, @"owner":@"person-a", @"name":@"Same host"}]} at:route];
    NSString *key = [app.directory keyAt:route space:A];
    [app.directory visit:key task:T2 peer:nil];
    app.personal = [[WKWebView alloc] initWithFrame:app.content.bounds configuration:app.home.configuration];
    [app display:app.personal];
    NSUInteger before = documentLoads;
    app.account = @"person-a";
    app.hosts = @[@{@"pin":pin,@"name":@"atlas",@"online":@NO}];
    [app checkJoinedAccount];
    check(documentLoads == before, @"an offline host stays cold");
    app.hosts = @[@{@"pin":pin,@"name":@"atlas",@"online":@YES}];
    [app checkJoinedAccount];
    until(^BOOL { return app.recentViews.firstObject.shellReady && !app.recentViews.firstObject.loading; },
        @"verified host is ready before switching");
    [app checkJoinedAccount];
    check(app.personal.superview && !app.activeKey && documentLoads == before+1 && app.recentViews.count == 1 &&
          !parameter(app.recentViews.firstObject.URL, @"task") &&
          [parameter([app.directory entryURL:key], @"task") isEqual:T2],
          @"one background connection per host leaves the current screen and history alone");
    [app switchWorkspace:key destination:[app.directory entryURL:key]];
    until(^BOOL { return app.web.superview && app.synced && !app.openingKey && [parameter(app.web.URL,@"task") isEqual:T2]; },
        @"recheck the requested chat before revealing a prepared connection");
    check(documentLoads == before+1, @"opening the chat reuses the prepared document");
    [app showPersonal:nil];
    app.account = @"person-b";
    [app checkJoinedAccount];
    check(!app.recentViews.count && documentLoads == before+1, @"another account cannot reuse the previous page");
    app.account = @"person-a";
    [app checkJoinedAccount];
    [app switchWorkspace:key destination:[app.directory destination:key kind:@"new" identifier:nil]];
    until(^BOOL { return app.web.superview && app.synced && !app.openingKey && [app.web.URL.fragment isEqual:@"new-chat"]; },
        @"an immediate click takes over the in-flight navigation");
    check(documentLoads == before+2, @"a click during preparation does not connect twice");
    [app showPersonal:nil];
    app.origin = @"https://opensci.chat";
    NSDictionary *request = @{@"action":@"accountKeys", @"subject":@"person-a"};
    NSDictionary *target = @{@"kind":@"search", @"id":@"exa", @"provider":@"exa", @"endpoint":@"https://api.exa.ai"};
    NSMutableDictionary *extra = [target mutableCopy];
    extra[@"key"] = @"must-never-cross-the-bridge";
    NSDictionary *inventory = @{@"subject":@"person-a", @"keys":@[extra]};
    __block NSInteger replies = 0;
    [app privateKeys:request reply:^(id result, NSString *error) {
        check(!error && [result[@"keys"] isEqual:@[target]], @"only provider metadata reaches the private page");
        replies++;
    }];
    app.pendingKeys(inventory, 200);
    [app privateKeys:request reply:^(id result, NSString *error) {
        check(!result && error.length, @"a late inventory response cannot cross an account switch");
        replies++;
    }];
    [app.directory useAccount:@"person-b"];
    app.pendingKeys(inventory, 200);
    app.pendingKeys = nil;
    check(replies == 2, @"both inventory reads finished");
    [app.window orderOut:nil];
}

static void checkColdLaunch(NSString *base, NSUserDefaults *prefs) {
    NSString *origin = @"https://router.example";
    NSString *pin = [@"" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
    NSString *route = [NSString stringWithFormat:@"%@/connect/%@/workspace", origin, pin];
    WorkspaceDirectory *prior = [[WorkspaceDirectory alloc] initWithOrigin:origin defaults:prefs];
    [prior reconcile:@{@"subject":@"person-a", @"spaces":@[@{@"id":A, @"owner":@"person-a", @"name":@"Prior lab"}]}
                  at:[NSURL URLWithString:route]];
    [prefs setObject:route forKey:@"lastWorkspace"]; // A previous build saved a global route.
    NSUInteger before = documentLoads;
    TestDesktop *app = launch(base, prefs, nil);
    WKContentWorld *page = WKContentWorld.pageWorld;
    void (^checkPrivateHome)(NSString *) = ^(NSString *reason) {
        [app publish:@{@"stage":@"new"}];
        check([js(app.home, @"!document.querySelector('#previous:not([hidden]), #workspace-list button, "
                            "#home-destination option[value^=https]')", page) boolValue] &&
              app.onHome && !app.openingKey && documentLoads == before, reason);
    };
    checkPrivateHome(@"cold launch cannot preload or offer the prior host during verification");
    check(app.pendingAccount != nil, @"the cold-launch account request is pending");
    app.pendingAccount(nil, 503);
    app.pendingAccount = nil;
    checkPrivateHome(@"a failed account check leaves the prior host private");
    app.account = @"person-b";
    [app checkJoinedAccount];
    js(app.home, @"void send('resume')", page);
    checkPrivateHome(@"another account cannot resume the prior host");
    app.account = @"";
    [app checkJoinedAccount];
    checkPrivateHome(@"signed-out launch cannot resume the prior host");
    app.account = nil;
    [app checkJoinedAccount];
    js(app.home, @"const note=document.getElementById('home-note');note.value='Local note';"
                  "note.dispatchEvent(new Event('input'))", page);
    app.pendingAccount(@{@"subject":@"person-a"}, 200);
    app.pendingAccount = nil;
    check([js(app.home, @"note.value==='Local note' && document.querySelector('#workspace-list strong')?.textContent==='Prior lab'", page) boolValue]
          && app.onHome && !app.openingKey && documentLoads == before,
          @"verification restores the matching account’s shortcut without interrupting a Home draft");
    js(app.home, @"note.value=''", page);
    app.account = @"person-a";
    [app startChatHome:nil];
    until(^BOOL { return !app.onHome && [app.activeKey isEqual:[route stringByAppendingFormat:@"?space=%@", A]]
                  && [app.web.URL.fragment isEqual:@"new-chat"]; },
          @"the verified account can reopen its joined workspace");
    check(documentLoads == before + 1, @"verified reopen needs just the requested document");
    app.account = @"person-b";
    js(app.web, @"localStorage.account='person-b'", page);
    [app switchWorkspace:app.activeKey destination:app.web.URL];
    until(^BOOL { return app.onHome && !app.openingKey && [app.directory.accountSubject isEqual:@"person-b"]; },
          @"a changed account returns to its own directory");
    check(documentLoads == before + 1, @"account changes do not reload the former host behind Home");
    [app.window orderOut:nil];
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        NSString *base = [NSString stringWithUTF8String:argv[1]];
        NSString *suite = [@"org.belltower.navigation-test." stringByAppendingString:NSUUID.UUID.UUIDString];
        NSUserDefaults *prefs = [[NSUserDefaults alloc] initWithSuiteName:suite];
        if (argc > 2) checkPersonalLaunch(base, prefs, [NSString stringWithUTF8String:argv[2]]);
        NSString *coldSuite = [suite stringByAppendingString:@".cold"];
        NSUserDefaults *prior = [[NSUserDefaults alloc] initWithSuiteName:coldSuite];
        checkPreparation(base, prior);
        [prior removePersistentDomainForName:coldSuite];
        checkColdLaunch(base, prior);
        [prior removePersistentDomainForName:coldSuite];
        TestDesktop *app = launch(base, prefs, @"person-a");
        WKContentWorld *page = WKContentWorld.pageWorld;
        check([js(app.home, @"document.getElementById('home-destination').querySelector('option[value=new]') !== null",
                  page) boolValue],
              @"New container is available in the host picker");
        js(app.home, @"const note=document.getElementById('home-note');note.value='First local note';"
            "note.dispatchEvent(new Event('input'))", page);
        check([js(app.home, @"!document.getElementById('home-page').hidden && document.getElementById('new-page').hidden",
                  page) boolValue], @"first use starts at the composer");
        js(app.home, @"document.getElementById('home-destination').value='new';document.getElementById('home-destination').dispatchEvent(new Event('change'))", page);
        check([js(app.home, @"!document.getElementById('new-page').hidden", page) boolValue],
              @"an explicitly requested workspace can be named");
        [app showHome:nil];
        js(app.home, @"document.getElementById('home-destination').value='join';document.getElementById('home-destination').dispatchEvent(new Event('change'))", page);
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
        check([js(app.web, @"document.getElementById('draft-input').value", page) isEqual:@""],
              @"joining another host cannot receive the Mac setup draft");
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
              @"routed page cannot access native controls or the private conversation directory");
        void (^switchWorkspace)(NSString *) = ^(NSString *key) {
            // Same isolated-world message emitted by a workspace directory click.
            js((WKWebView *)app.content.subviews.lastObject,
               [NSString stringWithFormat:@"void "
                                          @"webkit.messageHandlers.workspaceNavigation.postMessage({action:'"
                                          @"switch',value:'%@'})",
                                          key],
               app.navigationWorld);
        };
        until(^BOOL { return [app.directory destination:keyB kind:@"chat" identifier:U1] != nil; },
              @"unvisited conversations enter the verified host directory");
        NSUInteger beforeSwitch = documentLoads;
        js(pageA,[NSString stringWithFormat:@"void webkit.messageHandlers.workspaceNavigation.postMessage({action:'conversation',value:'%@',kind:'chat',id:'%@'})",keyB,U1],app.navigationWorld);
        until(
            ^BOOL {
                return [app.activeKey isEqual:keyB];
            },
            @"directory switched to the other workspace");
        check(app.content.subviews.lastObject == pageA && app.bar.hidden, @"original workspace stays visible during a cold connection");
        js(app.web, @"localStorage.removeItem('holdSpace');document.getElementById('app').hidden=false", page);
        until(^BOOL { return app.content.subviews.lastObject == app.web; }, @"connected workspace appears");
        until(^BOOL {
            return [js(app.web, @"window.fixturePicker?.querySelector('select')?.value", app.navigationWorld) isEqual:keyB];
        }, @"a directory received before the workspace opens still populates the picker");
        check(documentLoads == beforeSwitch+1, @"first visit loads one document");
        js(app.web, [NSString stringWithFormat:@"openChat('%@')", U1], page);
        until(
            ^BOOL {
                return [parameter([app.directory entryURL:keyB], @"task") isEqual:U1];
            },
            @"second workspace chat saved");
        switchWorkspace(keyA);
        until(
            ^BOOL {
                return [app.activeKey isEqual:keyA] && app.content.subviews.lastObject == pageA && [parameter(app.web.URL, @"task") isEqual:T2];
            },
            @"directory reopened the exact earlier chat");
        check(documentLoads == beforeSwitch+1 && [js(app.web, @"document.getElementById('draft').value", page) isEqual:@"unsent note"],
              @"returning reuses the authenticated document and preserves the unsent draft");
        js(app.web, @"void webkit.messageHandlers.workspaceNavigation.postMessage({action:'home',value:''})",
           app.navigationWorld);
        until(^BOOL { return !app.onHome && !app.openingKey && [app.web.URL.fragment isEqual:@"new-chat"]
                            && [app.activeKey isEqual:keyA]; }, @"B opened a new chat in the current workspace");
        until(^BOOL { return [js(app.web, @"document.activeElement.id",page) isEqual:@"draft-input"]; },
              @"the visible draft takes keyboard focus");
        NSUInteger homeLoads = documentLoads;
        js(app.web, @"void webkit.messageHandlers.workspaceNavigation.postMessage({action:'directory'})",
           app.navigationWorld);
        until(^BOOL { return app.onHome && [js(app.home, @"!document.getElementById('directory-page').hidden",page) boolValue]; },
              @"All workspaces opens the owner directory");
        check([js(app.home, @"document.querySelector('.workspace-row strong').textContent", page)
                  isEqual:@"Proof workshop"],
              @"home sorted by recency");
        WorkspaceDirectory *again = [[WorkspaceDirectory alloc] initWithOrigin:app.origin defaults:prefs];
        check(!again.entries.count && ![again entryURL:keyA],
              @"relaunch hides joined shortcuts until the account is verified");
        [again useAccount:@"person-a"];
        check([parameter([again entryURL:keyA], @"task") isEqual:T2] &&
                  [parameter([again entryURL:keyB], @"task") isEqual:U1],
              @"both chat choices survive relaunch");
        check([again.entries[0][@"key"] isEqual:keyA] && [again.entries[1][@"key"] isEqual:keyB],
              @"workspace positions remain stable");
        check([parameter([again destination:keyA kind:@"chat" identifier:T2], @"task") isEqual:T2] &&
              ![again destination:keyB kind:@"chat" identifier:T2], @"recent chat is scoped to its workspace");
        NSDictionary *listedChat = @{@"kind":@"chat", @"id":T1, @"title":@"Proof notes", @"updated":@123};
        NSArray *priorRecent = again.entries[0][@"recent"];
        [again rememberRecent:@[] workspace:keyA];
        [again updateCatalog:@[listedChat] space:A at:[NSURL URLWithString:keyA]];
        WorkspaceDirectory *reopened = [[WorkspaceDirectory alloc] initWithOrigin:app.origin defaults:prefs];
        [reopened useAccount:@"person-a"];
        check([parameter([reopened destination:keyA kind:@"chat" identifier:T1], @"task") isEqual:T1],
              @"an unvisited chat in the host catalog survives reopening");
        check(![reopened destination:keyB kind:@"chat" identifier:T1], @"catalog entries are scoped to their workspace");
        [reopened updateCatalog:@[] space:A at:[NSURL URLWithString:keyA]];
        check(![again destination:keyA kind:@"chat" identifier:T1], @"a removed chat disappears from the catalog");
        [again rememberRecent:priorRecent workspace:keyA];
        check(![js(pageA, @"Boolean(document.getElementById('draft-destination').shadowRoot)", page) boolValue],
              @"other workspace choices remain in the isolated world");
        [app switchWorkspace:keyA];
        until(^BOOL { return !app.onHome && app.content.subviews.lastObject == pageA; }, @"Home resumes the live workspace");
        check(documentLoads == homeLoads, @"Home to the same chat does not reload");
        [app switchWorkspace:keyB];
        [app switchWorkspace:keyA];
        until(^BOOL { return !app.openingKey && [app.activeKey isEqual:keyA]; }, @"last workspace selection wins");
        check(documentLoads == homeLoads, @"warm workspace switches do not reload");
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
        js(app.home, @"document.getElementById('local-draft').requestSubmit()", page);
        until(
            ^BOOL {
                return [app.directory.entries.firstObject[@"name"] isEqual:@"Shared container"] &&
                       [app.activeKey hasSuffix:@"33333333-3333-4333-8333-333333333333"];
            },
            @"Shared hosting creates the first container directly");
        check([js(app.web, @"localStorage.createCalls", page) isEqual:@"1"], @"one create request");
        until(^BOOL { return [js(app.web, @"document.getElementById('draft-input').value",page) isEqual:@"First local note"] &&
             [js(app.home, @"document.getElementById('home-note').value",page) isEqual:@""]; },
             @"first-run note arrives unsent in exactly the newly created local workspace");
        [app startChatHome:nil];
        check([app.web.URL.fragment isEqual:@"new-chat"], @"Home keeps the current draft open");
        check([app.web.URL.host isEqual:@"127.0.0.1"] && [app.directory.entries.firstObject[@"device"] boolValue],
              @"New workspace used the local host and device directory");
        [app showHome:nil];
        js(app.home, @"document.getElementById('local-draft').requestSubmit()", page);
        until(^BOOL { return !app.onHome && app.web.shellReady && [app.web.workspaceKey hasSuffix:@"33333333-3333-4333-8333-333333333333"] &&
            [app.web.URL.fragment isEqual:@"new-chat"]; }, @"Open local chat reuses the owned workspace");
        check([js(app.web, @"localStorage.createCalls", page) isEqual:@"1"], @"returning to local chat did not create a second workspace");
        js(app.web, @"document.getElementById('draft-input').value=localStorage.savedDraft='Existing local draft'", page);
        [app showHome:nil];
        js(app.home, @"document.getElementById('home-note').value='Different note';document.getElementById('local-draft').requestSubmit()", page);
        until(^BOOL { return app.onHome && [js(app.home, @"!document.getElementById('error').hidden && document.getElementById('error').textContent.includes('already has a draft')", page) boolValue]; },
              @"a collision preserves the local draft and explains how to open it");
        check([js(app.home, @"document.getElementById('home-note').value", page) isEqual:@"Different note"], @"the new text remains available on Home");
        check([js(app.web, @"document.getElementById('draft-input').value", page) isEqual:@"Existing local draft"], @"the existing local draft remains intact");
        js(app.home, @"document.getElementById('home-note').value=''", page);
        [app switchWorkspace:keyA];
        until(^BOOL { return [app.activeKey isEqual:keyA] && !app.openingKey; }, @"returned to joined workspace");
        app.account = @"";
        js(app.web, @"window.fetch=async()=>new Response(null,{status:401});void 0", page);
        [app switchWorkspace:keyA destination:app.web.URL];
        until(^BOOL { return app.needsSignIn && app.directory.entries.count == 1; }, @"expired sign-in retains local workspace");
        check([js(app.home, @"document.getElementById('account-signin').textContent", page)
                  isEqual:@"Sign in with ORCID"], @"Home offers sign-in when the desktop session expires");
        check([js(app.home, @"!document.getElementById('remote-account').hidden",page) boolValue],
              @"the signed-out directory has one sign-in action");
        app.account = @"person-a";
        js(app.home, @"document.getElementById('account-signin').click()", page);
        until(^BOOL { return ((FixtureView *)app.web).loginPath && app.onHome && !app.needsSignIn && app.directory.entries.count; },
              @"sign-in from Home returns to the populated directory");
        check([((FixtureView *)app.web).loginPath isEqual:@"/connect/login/account"], @"directory sign-in selects no prior host");
        app.account = @"visitor";
        js(app.web, @"localStorage.account='visitor'", page);
        [app switchWorkspace:keyA];
        until(^BOOL { return app.onHome && !app.openingKey && app.directory.entries.count == 1; },
              @"changing the router account cannot reveal a retained conversation");
        [app.directory reconcile:@{@"subject" : @"person-b", @"spaces" : @[]} at:[NSURL URLWithString:route]];
        check(app.directory.entries.count == 1, @"another account still has device access");
        [app.directory useAccount:@"person-a"];
        [app.directory updateCatalog:@[@{@"kind":@"dm", @"id":@"lab/peer", @"title":@"Lior", @"updated":@1}]
                               space:A at:[NSURL URLWithString:keyA]];
        NSURL *direct = [app.directory destination:keyA kind:@"dm" identifier:@"lab/peer"];
        check([parameter(direct,@"space") isEqual:A] && [direct.fragment isEqual:@"dm/lab/peer"] &&
              !parameter(direct,@"task"), @"DM shortcut identifies only its workspace and peer");
        [app.directory visit:keyA task:T2 peer:@"device-local/Lab #1%"];
        NSURL *lastDM = [app.directory entryURL:keyA];
        check([directPeer(lastDM) isEqual:@"device-local/Lab #1%"] && !parameter(lastDM,@"task"),
              @"returning to a DM restores the member's full identity independently of the last agent chat");
        app.account = @"person-a";
        js(app.web, @"localStorage.account='person-a';localStorage.removeItem('revokedSpace')", page);
        [app switchWorkspace:keyA destination:[app.directory destination:keyA kind:@"new" identifier:nil]];
        until(^BOOL { return !app.onHome && !app.openingKey && [app.web.URL.fragment isEqual:@"new-chat"]; },
              @"new chat opens directly in the chosen workspace");
        check(!parameter(app.web.URL,@"task"), @"a new draft has no previous chat in its URL");
        until(^BOOL {
            return [js(app.web, @"window.fixturePicker?.querySelector('select')?.value", app.navigationWorld) isEqual:keyA];
        }, @"new chat picker selects its actual host and workspace");
        NSDictionary *localHost = app.host;
        [app publish:@{@"stage":@"stopped", @"workspace":hostRoute}];
        app.account = nil;
        [app showHomePage:@"home" automatic:YES];
        check([js(app.home, @"!document.getElementById('home-page').hidden && !document.getElementById('opening-status').textContent", page) boolValue]
              && app.onHome && !app.openingKey, @"automatic reopen waits for verification when the local host is stopped");
        app.pendingAccount(@{@"subject":@"person-a"}, 200);
        app.pendingAccount = nil;
        until(^BOOL { return !app.onHome && !app.openingKey && [app.activeKey isEqual:keyA] && [app.web.URL.fragment isEqual:@"new-chat"]; },
              @"a verified joined workspace automatically reopens for a new chat");
        [app publish:localHost];
        app.account = @"person-a";
        [app showWorkspaces:nil];
        until(^BOOL { return app.onHome; }, @"bundled Workspaces opens for a host without settings navigation");
        NSString *freshPin = [@"" stringByPaddingToLength:64 withString:@"e" startingAtIndex:0];
        NSString *freshRoute = [NSString stringWithFormat:@"%@/connect/%@/workspace", app.origin, freshPin];
        [app updateHostDirectory:@{@"subject":@"person-a", @"hosts":@[
            @{@"pin":freshPin, @"name":@"Lab Linux", @"online":@YES},
            @{@"pin":pin, @"name":@"Field laptop", @"online":@NO}]} status:200];
        [app drawDirectory];
        until(^BOOL { return [js(app.home, @"[...document.querySelectorAll('#workspace-list button:disabled')].some(row => "
                                 "row.querySelector('strong').textContent.includes('Field laptop') && row.querySelector('small').textContent === 'Offline')",page) boolValue]; },
              @"a previously opened host is marked offline in the host list");
        check([js(app.home, @"(() => { const options = [...document.querySelectorAll('#home-destination option')];"
                             "const offline=options.filter(o=>o.text.includes('Field laptop'));"
                             "return offline.length === 2 && offline.every(o=>o.disabled) && "
                             "['Proof workshop','Combinatorics lab'].every(name=>offline.some(o=>o.text.includes(name))) && "
                             "options.filter(o=>o.text==='Lab Linux' && !o.disabled).length===1; })()",page) boolValue],
              @"the picker lists both offline containers without adding a duplicate host and offers the new host once");
        [app updateHostDirectory:@{@"subject":@"person-b", @"hosts":@[]} status:200];
        [app openOwnedHost:freshRoute];
        check(app.onHome && !app.ownedHosts.count, @"a different account cannot open a previous host choice");
        [app updateHostDirectory:@{@"subject":@"person-a", @"hosts":@[@{@"pin":freshPin,@"name":@"Lab Linux",@"online":@YES}]} status:200];
        [app drawDirectory];
        until(^BOOL { return [js(app.home, [NSString stringWithFormat:@"[...document.querySelectorAll('#home-destination option')].some(o=>o.value==='%@')",freshRoute],page) boolValue]; }, @"new host is a selectable destination");
        js(app.home, [NSString stringWithFormat:@"const dest=document.getElementById('home-destination');"
            "dest.value='%@';dest.dispatchEvent(new Event('change'))",freshRoute],page);
        until(^BOOL { return !app.onHome; }, @"selecting an account-owned host leaves Home");
        until(^BOOL { return [app.web.URL.path containsString:freshPin]; },
              @"the host opens at its pinned workspace URL");
        until(^BOOL { return app.web.shellReady && app.synced; }, @"the last remote workspace opened");
        NSString *remoteKey = app.activeKey;
        NSURL *remoteURL = app.web.URL;
        js(app.web, @"document.getElementById('draft').value='Pending experiment'",page);
        app.account = nil;
        [app showHome:nil];
        check(app.pendingAccount && ![app.directory entryURL:keyA], @"pending shortcuts cannot be opened");
        NSString *localOnly = @"document.querySelectorAll('#workspace-list .workspace-row').length === 1 && "
             "document.querySelector('#workspace-list strong').textContent === 'Shared container' && "
             "!document.querySelector('#owned-hosts button') && !document.querySelector('#home-destination optgroup') && "
             "![...document.querySelectorAll('#home-destination option')].some(o=>o.text.includes('Proof workshop'))";
        until(^BOOL { return [js(app.home, localOnly, page) boolValue]; },
              @"only local entries are available while account verification is pending");
        [app showHomePage:@"home" automatic:YES];
        until(^BOOL { return !app.onHome && app.web.device && [app.web.URL.fragment isEqual:@"new-chat"]; },
              @"a cached remote cannot block a ready local composer");
        NSString *localKey = app.activeKey;
        NSString *pickerHasRemote = [NSString stringWithFormat:
            @"!!window.fixturePicker?.querySelector('option[value=\"%@\"]')",keyA];
        until(^BOOL { return [js(app.web, @"window.fixturePicker?.querySelector('select')?.value", app.navigationWorld) isEqual:localKey]; },
              @"local picker is ready before account verification completes");
        check(![js(app.web, pickerHasRemote, app.navigationWorld) boolValue], @"local picker hides pending joined entries");
        app.pendingAccount(@{@"subject":@"person-a"}, 200);
        app.pendingAccount = nil;
        until(^BOOL { return [js(app.web, pickerHasRemote, app.navigationWorld) boolValue]; },
              @"verification restores only this account’s shortcuts in the local picker");
        check(!app.onHome && [app.activeKey isEqual:localKey], @"verification leaves the local composer in place");
        NSURL *localURL = app.web.URL;
        [app switchWorkspace:remoteKey destination:remoteURL];
        until(^BOOL { return !app.openingKey && [app.activeKey isEqual:remoteKey]; }, @"return to the verified remote");
        check([js(app.web, @"document.getElementById('draft').value",page) isEqual:@"Pending experiment"],
              @"temporary account verification preserves the remote draft");
        [app switchWorkspace:localKey destination:localURL];
        until(^BOOL { return !app.openingKey && [app.activeKey isEqual:localKey]; }, @"return to the local composer");
        [app checkJoinedAccount];
        void (^lateReply)(NSDictionary *, NSInteger) = app.pendingAccount;
        app.pendingAccount = nil;
        check(![js(app.web, pickerHasRemote, app.navigationWorld) boolValue], @"rechecking hides the prior account");
        app.account = @"person-b";
        [app checkJoinedAccount];
        lateReply(@{@"subject":@"person-a"}, 200);
        check([app.directory.accountSubject isEqual:@"person-b"] && [js(app.home,localOnly,page) boolValue] &&
              ![js(app.web,pickerHasRemote,app.navigationWorld) boolValue], @"a late reply cannot restore a previous account");
        js(app.web, @"localStorage.brokenChatModule='1'", page);
        [app showHome:nil];
        [app markOpening:localKey];
        [app loadWorkspaceTarget:localURL];
        until(^BOOL { return app.onHome && !app.openingKey &&
              [js(app.home, @"!document.getElementById('error').hidden",page) boolValue]; },
              @"a failed module load returns to Home with an error");
        NSString *loadError = js(app.home, @"document.getElementById('error').textContent",page);
        check([loadError containsString:@"Select the host to retry"],
              [@"host recovery instructions: " stringByAppendingString:loadError]);
        js(app.web, @"localStorage.removeItem('brokenChatModule')", page);
        [app switchWorkspace:localKey destination:localURL];
        until(^BOOL { return !app.onHome && app.web.shellReady && [app.activeKey isEqual:localKey]; },
              @"retry opens the same workspace");
        [again signOut];
        check(again.entries.count == 1 && [again.entries[0][@"device"] boolValue], @"sign-out keeps local navigation");
        [NSFileManager.defaultManager removeItemAtURL:app.state error:NULL];
        [prefs removePersistentDomainForName:suite];
        puts("PASS: A → B → A used one first-visit document load. Warm workspace and Home returns used zero. "
             "Chat, draft, revoked access, sign-in, first-host discovery, account switching, invitations and relaunch passed.");
    }
    return 0;
}
