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
// Capture real notification requests without prompting for permission or posting
// test messages to the developer's Notification Center.
@interface TestBell : SatherDock
@property(nonatomic) NSUInteger rings;
@property(nonatomic) NSTimeInterval started;
@end
@implementation TestBell
- (void)ring {
    self.rings++;
    self.started = NSProcessInfo.processInfo.systemUptime;
}
@end

@interface TestNotifications : NSObject
@property(nonatomic) UNAuthorizationStatus authorizationStatus;
@property(nonatomic) UNNotificationSetting soundSetting;
@property(nonatomic, strong) UNNotificationRequest *latest;
@property(nonatomic) NSUInteger deliveries;
@end
@implementation TestNotifications
- (void)getNotificationSettingsWithCompletionHandler:(void (^)(UNNotificationSettings *))callback {
    callback((id)self);
}
- (void)addNotificationRequest:(UNNotificationRequest *)request withCompletionHandler:(void (^)(NSError *))completion {
    self.latest = request;
    self.deliveries++;
    if (completion) completion(nil);
}
- (void)removePendingNotificationRequestsWithIdentifiers:(NSArray *)identifiers {}
- (void)removeDeliveredNotificationsWithIdentifiers:(NSArray *)identifiers {
    if ([identifiers containsObject:self.latest.identifier]) self.latest = nil;
}
- (void)removeAllPendingNotificationRequests {}
- (void)removeAllDeliveredNotifications { self.latest = nil; }
@end

@interface TestDesktop : Desktop
@property(nonatomic) BOOL foreground;
@property(nonatomic, copy) NSString *account;
@property(nonatomic, copy) NSString *privateChatError;
@property(nonatomic, copy) NSArray *hosts;
@property(nonatomic, copy) void (^pendingAccount)(NSDictionary *, NSInteger);
@end
@implementation TestDesktop
- (BOOL)chatWindowInFront { return self.foreground; }
- (void)personalFailure:(NSString *)reason {
    self.privateChatError = reason;
    [super personalFailure:reason];
}
- (NSURL *)commandLineHome {
    NSString *root = NSProcessInfo.processInfo.environment[@"HOME"];
    return [NSURL fileURLWithPath:[root stringByAppendingPathComponent:@"CLI home Ω"] isDirectory:YES];
}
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
    check(self.accountProfile.length == 64 && [project.lastPathComponent isEqual:self.accountProfile]
          && [data.lastPathComponent isEqual:self.accountProfile], @"the verified account owns the project and journal");
    [super startPersonalServer:program
                       project:[self.state URLByAppendingPathComponent:project.lastPathComponent]
                          data:data];
}
- (void)fetchJoinedAccount:(NSArray *)known reply:(void (^)(NSDictionary *, NSInteger))reply {
    if (!self.account) self.pendingAccount = reply;
    else if (!self.account.length) reply(nil, 401);
    else reply(@{@"subject":self.account, @"hosts":self.hosts ?: @[]}, 200);
}
- (NSMutableDictionary *)controllerEnvironment {
    NSMutableDictionary *env = [super controllerEnvironment];
    // Navigation uses router.example. Native controllers use the disposable HTTPS issuer.
    env[@"BELLTOWER_ACCOUNT_ORIGIN"] = NSProcessInfo.processInfo.environment[@"BELLTOWER_ACCOUNT_ORIGIN"];
    return env;
}
@end

static TestDesktop *launch(NSString *base, NSUserDefaults *prefs, NSString *account) {
    @autoreleasepool {
        TestDesktop *app = [TestDesktop new];
        app.origin = @"https://router.example";
        app.accountProfile = [@"" stringByPaddingToLength:64 withString:@"d" startingAtIndex:0];
        app.account = account;
        app.directory = [[WorkspaceDirectory alloc] initWithOrigin:app.origin defaults:prefs];
        [app.directory useDeviceProfile:app.accountProfile];
        app.navigationWorld = [WKContentWorld worldWithName:@"Belltower workspace navigation"];
        app.resources = [NSURL fileURLWithPath:base isDirectory:YES];
        app.homeFile = [app.resources URLByAppendingPathComponent:@"home/index.html"];
        app.workspaceScript = [app resourceText:@"macos/workspace.js"];
        app.commandLineScript = [app resourceText:@"macos/command-line.js"];
        app.notificationScript = [app resourceText:@"macos/message-notifications.js"];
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
        [app addDesktopScripts:remote];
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

static void checkCommandLineTools(TestDesktop *app) {
    WKContentWorld *page = WKContentWorld.pageWorld;
    NSURL *home = app.commandLineHome;
    NSFileManager *files = NSFileManager.defaultManager;
    NSURL *bin = [home URLByAppendingPathComponent:@".local/bin"];
    js(app.personal, @"const search = document.getElementById('settings-filter'); search.value='CLI';"
        "search.dispatchEvent(new Event('input'));search.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter'}))", page);
    until(^BOOL { return [js(app.personal, @"location.hash==='#settings/general' && "
          "!!document.getElementById('command-line-tools')?.offsetWidth", page) boolValue]; },
          @"searching for CLI finds the Mac setting");
    check([js(app.personal, @"!window.webkit.messageHandlers.commandLine", page) boolValue],
          @"the page cannot invoke the command installer");
    if ([NSProcessInfo.processInfo.environment[@"BELLTOWER_WEB_DEV"] boolValue]) {
        until(^BOOL { return [js(app.personal, @"document.querySelector('#command-line-tools button').hidden", page) boolValue]; },
              @"a server-only dev preview cannot install missing tools");
        return;
    }
    until(^BOOL { return [js(app.personal, @"!!document.querySelector('#command-line-tools button:enabled:not([hidden])')", page) boolValue]; },
          @"a packaged app offers installation");
    js(app.personal, @"document.querySelector('#command-line-tools button').click()", page);
    check(!app.window.attachedSheet && ![files fileExistsAtPath:bin.path], @"synthetic clicks cannot install");
    for (NSNumber *response in @[@(NSAlertSecondButtonReturn), @(NSAlertFirstButtonReturn)]) {
        js(app.personal, @"void webkit.messageHandlers.commandLine.postMessage('install')"
            ".then(s=>window.cliResult=s.state)", app.navigationWorld);
        until(^BOOL { return app.window.attachedSheet != nil; }, @"installation requires native confirmation");
        [app.window endSheet:app.window.attachedSheet returnCode:response.integerValue];
        BOOL confirmed = response.integerValue == NSAlertFirstButtonReturn;
        until(^BOOL { return [js(app.personal, @"window.cliResult", app.navigationWorld)
                                    isEqual:confirmed ? @"installed" : @"available"]; }, @"installation response");
        check([files fileExistsAtPath:bin.path] == confirmed, @"cancellation leaves the home unchanged");
    }
    check([BTCommandLineTools(app.resources, home, YES)[@"state"] isEqual:@"installed"],
          @"installing twice keeps the same tools");
    for (NSString *name in @[@"belltower", @"bt-record"]) {
        NSURL *path = [bin URLByAppendingPathComponent:name];
        check([files isExecutableFileAtPath:path.path] && [path.URLByResolvingSymlinksInPath.path
            hasSuffix:[@"Contents/Helpers/" stringByAppendingString:name]], @"public command points inside the app");
    }
    js(app.personal, @"document.querySelector('a[href=\"#settings/account\"]').click();"
        "document.querySelector('a[href=\"#settings/general\"]').click()", page);
    until(^BOOL { return [js(app.personal, @"document.querySelector('#command-line-tools button').hidden && "
        "!document.querySelector('#command-line-tools details').hidden", page) boolValue]; },
        @"reopening General reports the installed tools and offers Terminal setup");
    // A second command can conflict even if the launcher name is free.
    NSURL *other = [home URLByAppendingPathComponent:@"standalone"];
    NSURL *otherBin = [other URLByAppendingPathComponent:@".local/bin"];
    NSURL *existing = [otherBin URLByAppendingPathComponent:@"bt-record"];
    check([files createDirectoryAtURL:otherBin withIntermediateDirectories:YES attributes:nil error:NULL] &&
          [files createSymbolicLinkAtPath:existing.path withDestinationPath:@"missing" error:NULL], @"fixture link");
    check([BTCommandLineTools(app.resources, other, YES)[@"state"] isEqual:@"conflict"] &&
          [[files destinationOfSymbolicLinkAtPath:existing.path error:NULL] isEqual:@"missing"] &&
          ![files fileExistsAtPath:[otherBin URLByAppendingPathComponent:@"belltower"].path],
          @"a dangling link protects the whole existing install");
    NSURL *standalone = [otherBin URLByAppendingPathComponent:@"belltower"];
    NSData *original = [@"standalone launcher" dataUsingEncoding:NSUTF8StringEncoding];
    check([original writeToURL:standalone options:NSDataWritingWithoutOverwriting error:NULL] &&
          [BTCommandLineTools(app.resources, other, YES)[@"state"] isEqual:@"conflict"] &&
          [[NSData dataWithContentsOfURL:standalone] isEqual:original],
          @"a separately installed launcher stays unchanged");
    NSLog(@"PASS command-line tools, consent, independent installs and link targets");
}

static void checkPersonalLaunch(NSString *base, NSUserDefaults *prefs, NSString *bundle) {
    TestDesktop *app = launch(base, prefs, @"");
    TestNotifications *alerts = [TestNotifications new];
    alerts.authorizationStatus = UNAuthorizationStatusAuthorized;
    alerts.soundSetting = UNNotificationSettingEnabled;
    TestBell *bell = [TestBell new];
    app.dock = bell;
    app.notifications = (id)alerts;
    NSString *profile = NSProcessInfo.processInfo.environment[@"BELLTOWER_CONFIG_DIR"];
    check(profile.length && [NSProcessInfo.processInfo.environment[@"BELLTOWER_AUTH_STORE"] isEqual:@"file"],
          @"the private app check needs disposable settings");
    NSURL *resources = [[NSURL fileURLWithPath:bundle] URLByAppendingPathComponent:@"Contents/Resources"];
    app.resources = resources;
    if (![NSProcessInfo.processInfo.environment[@"BELLTOWER_WEB_DEV"] boolValue]) {
        app.commandLineScript = [app resourceText:@"command-line.js"];
        app.notificationScript = [app resourceText:@"message-notifications.js"];
    }
    app.state = [[NSURL fileURLWithPath:profile] URLByAppendingPathComponent:@"WorkspaceHost"];
    [app showPersonal:nil];
    WKContentWorld *page = WKContentWorld.pageWorld;
    until(^BOOL {
        return app.personalPort && !app.personal.loading &&
            [js(app.personal, @"!!document.getElementById('draft-input')?.getClientRects().length",page) boolValue];
    }, @"the packaged server opens a private composer in WebKit");
    check([js(app.personal, @"document.getElementById('draft-project').title.endsWith('/'+'d'.repeat(64)) && "
         "!document.querySelector('dialog[open]') && document.cookie === '' && "
         "!window.webkit.messageHandlers.desktop",page) boolValue], @"no invitation, setup gate or host bridge");
    check([js(app.personal, @"(() => { const r = id => document.getElementById(id).getBoundingClientRect();"
        "const input = r('draft-input'); return input.bottom > innerHeight - 130 && "
        "['draft-destination','draft-project','draft-audience'].every(id => r(id).width && r(id).bottom <= input.top+2); })()",page) boolValue],
        @"private chat context stays visible above the anchored composer");
    js(app.personal, @"const first=document.getElementById('draft-input'); first.value='Private draft';"
        "first.dispatchEvent(new Event('input')); first.form.requestSubmit()",page);
    until(^BOOL { return [js(app.personal, @"!!document.querySelector('.connect-provider[open] input')",page) boolValue]; },
          @"first send offers a provider instead of hosting");
    js(app.personal, @"document.querySelector('.connect-provider .home-link').click();"
        "const picker=document.querySelector('#draft-destination').shadowRoot.querySelector('select');"
        "picker.value='directory';picker.dispatchEvent(new Event('change'))",page);
    until(^BOOL { return !app.onHome && [js(app.personal, @"location.hash==='#settings/workspaces'",page) boolValue]; },
          @"Manage hosts opens settings in the same document");
    check([js(app.personal, @"!!document.getElementById('settings-filter').offsetWidth && "
        "['sidebar','tray-controls','chat-draft'].every(id=>!document.getElementById(id).getClientRects().length)",page) boolValue],
        @"Settings has its own navigation and hides both conversation trays");
    checkCommandLineTools(app);
    js(app.personal, @"document.querySelector('a[href=\"#settings/keys\"]').click()",page);
    until(^BOOL { return [js(app.personal, @"!!document.querySelector('#key-commands [data-provider=openai] .key-actions button')?.offsetWidth",page) boolValue]; },
          @"API keys lists OpenAI");
    js(app.personal, @"const openAI = () => document.querySelector('#key-commands [data-provider=openai]');"
        "openAI().querySelector('.key-actions button').click()",page);
    check([js(app.personal, @"document.activeElement === openAI().querySelector('input') && !!document.activeElement.offsetWidth",page) boolValue],
          @"Add key reveals and focuses the OpenAI key editor on the first click");
    js(app.personal, @"const apiField = openAI().querySelector('input'); apiField.value='fixture-openai'; apiField.form.requestSubmit()",page);
    until(^BOOL { return [js(app.personal, @"openAI()?.textContent.includes('Key saved.') && !openAI().querySelector('input')",page) boolValue]; },
          @"saving an OpenAI key updates the same settings page");
    js(app.personal, @"document.getElementById('leave-settings').click()",page);
    until(^BOOL { return app.personal.superview && [js(app.personal, @"location.hash==='#new-chat' && first.value",page) isEqual:@"Private draft"]; },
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
    app.hosts = @[@{@"pin":pin, @"online":@YES, @"name":@"atlas"},
                  @{@"pin":[pin stringByReplacingOccurrencesOfString:@"a" withString:@"b"],
                    @"online":@NO, @"name":@"atlas"}];
    // Model an existing Linux release whose default entry is named Personal.
    [app.remoteConfiguration.userContentController addUserScript:[[WKUserScript alloc]
        initWithSource:@"localStorage.freshHost='1';localStorage.firstName='Personal'"
        injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES]];
    app.account = @"person-a";
    app.accountSubject = app.account;
    [app checkJoinedAccount];
    until(^BOOL { return app.personal.superview && [app.directory.accountSubject isEqual:@"person-a"]; },
          @"account sign-in returns to the private chat");
    app.account = nil; // Keep the foreground presence request pending while opening the picker.
    [app applicationDidBecomeActive:[NSNotification notificationWithName:NSApplicationDidBecomeActiveNotification object:NSApp]];
    check(app.pendingAccount && [js(app.personal,
        @"const firstPicker = document.querySelector('#draft-destination').shadowRoot.querySelector('select');"
         "[...firstPicker.options]"
         ".some(o=>o.text.startsWith('atlas') && !o.disabled)",page) boolValue],
        @"a foreground refresh keeps the verified host selectable");
    app.account = @"person-a";
    app.pendingAccount(@{@"subject":app.account, @"hosts":app.hosts}, 200);
    app.pendingAccount = nil;
    check([js(app.personal,@"firstPicker.isConnected",page) boolValue],
          @"an unchanged host list does not replace the picker mid-selection");
    NSArray *available = app.hosts;
    app.hosts = @[@{@"pin":pin, @"online":@NO, @"name":@"atlas"}, available.lastObject];
    [app refreshHostPresence];
    check([js(app.personal, @"const hostPicker=()=>document.querySelector('#draft-destination').shadowRoot.querySelector('select');"
        "[...hostPicker().options].filter(o=>o.text.startsWith('atlas') && o.disabled).length===2",page) boolValue],
        @"a real presence change disables the offline host");
    app.hosts = available;
    [app refreshHostPresence];
    js(app.personal, @"const postLocal=(path,body)=>fetch(path,{method:'POST',headers:{'X-Belltower-Workspace':'1',"
                     "'Content-Type':'application/json'},body:JSON.stringify(body)}).then(r=>r.json());"
                     "void postLocal('/sessions',{project_root:'',display_name:'Local observations',connection_id:'openai'})"
                     ".then(async created=>{await window.refreshPrivateChat(); window.localDraft=created})",page);
    until(^BOOL { return [js(app.personal, @"Boolean(window.localDraft?.session)", page) boolValue]; },
          @"a private draft is available");
    check(!app.privateCatalog.count, @"an empty session stays out of recent chats");
    check(!alerts.deliveries && [js(app.personal, @"!window.webkit.messageHandlers.messageNotification && "
          "!window.openMessageNotification",page) boolValue], @"launch is quiet and the notification bridge is isolated");
    js(app.personal, @"void postLocal('/sessions/'+localDraft.session.session_id+'/chat',"
                     "{branch_id:localDraft.branch.branch_id,message_id:crypto.randomUUID(),participant:'Ada',text:'First observation'})"
                     ".then(()=>window.refreshPrivateChat())",page);
    until(^BOOL { return app.privateCatalog.count == 1; }, @"the first message puts the private session in the directory");
    check(!alerts.deliveries, @"sending your own message is quiet");
    // Simulate the server committing an assistant reply without calling a paid model.
    js(app.personal, @"const origFetch=window.fetch;window.fetch=async (...args)=>{const response=await origFetch(...args);"
        "if(!String(args[0]).startsWith('/chats?'))return response;"
        "const listing=await response.json();listing.incoming[localDraft.session.session_id]=42;"
        "listing.agent_replies={[localDraft.session.session_id]:42};return Response.json(listing)};"
        "void window.refreshPrivateChat()",page);
    until(^BOOL { return alerts.latest != nil; }, @"an incoming message on the private page alerts a background reader");
    UNNotificationRequest *firstAlert = alerts.latest;
    check(bell.rings == 1 && NSProcessInfo.processInfo.systemUptime - bell.started >= .195 &&
          firstAlert.content.sound && ![firstAlert.content.sound isEqual:UNNotificationSound.defaultSound],
          @"the local notification uses only Light, after the lead-in");
    check(alerts.deliveries == 1 && [firstAlert.content.title isEqual:@"Task complete"] &&
          !firstAlert.content.body.length && !firstAlert.content.userInfo.count &&
          [[NSUUID alloc] initWithUUIDString:firstAlert.identifier], @"an alert never includes chat text, title or destination");
    js(app.personal, @"void window.refreshPrivateChat().then(()=>window.refreshed=true)",page);
    until(^BOOL { return [js(app.personal, @"window.refreshed",page) boolValue]; }, @"repeat listing");
    check(alerts.deliveries == 1, @"refreshing the same message does not notify twice");
    js(app.personal, @"void (window.fetch=origFetch)",page);
    js(app.personal, @"document.getElementById('notice-dismiss').click()",page);
    until(^BOOL { return !alerts.latest; }, @"dismissing the in-app notice clears the Mac alert");
    js(app.personal, @"const pickAtlas=()=>{const s=hostPicker();s.value=[...s.options].find(o=>o.text.startsWith('atlas') && !o.disabled).value;"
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
    app.foreground = YES;
    js(app.web, @"const notice=document.getElementById('message-notice'), showNotice=task=>{"
        "notice.hidden=false;const button=document.getElementById('notice-open');"
        "button.onclick=()=>openChat(task);button.textContent='New message in Lab notes'};showNotice(a1)",page);
    check([js(app.web, @"!notice.hidden",page) boolValue] && alerts.deliveries == 1,
          @"while reading Belltower the in-app notice is enough");
    app.foreground = NO;
    js(app.web, @"openChat(a1);const stopButton=document.getElementById('stop-turn');stopButton.hidden=false;"
        "document.querySelector('#chats .chat-item[aria-current]').setAttribute('data-unread','');showNotice(a1)",page);
    js(app.web, @"void (stopButton.hidden=true)",page);
    check([js(app.web, @"stopButton.hidden",page) boolValue] && alerts.deliveries == 1,
          @"progress during a solo run and stopping it are both quiet");
    app.bellUntil = 0;
    alerts.authorizationStatus = UNAuthorizationStatusDenied;
    js(app.web, @"notice.dataset.source='agent';showNotice(a1)",page);
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.25]];
    check(alerts.deliveries == 1 && bell.rings == 1, @"denied alerts have no system sound or motion");
    alerts.authorizationStatus = UNAuthorizationStatusAuthorized;
    alerts.soundSetting = UNNotificationSettingDisabled;
    js(app.web, @"notice.dataset.source='agent';showNotice(a1)",page);
    until(^BOOL { return bell.rings == 2; }, @"a hosted completion begins a swing");
    js(app.web, @"showNotice(a1)",page);
    until(^BOOL { return alerts.deliveries == 2; }, @"a burst of hosted completions shares one strike");
    check(bell.rings == 2 && !alerts.latest.content.sound && [alerts.latest.content.title isEqual:@"Task complete"],
          @"a remote completion respects muted notification sounds");
    alerts.soundSetting = UNNotificationSettingEnabled;
    NSString *superseded = alerts.latest.identifier;
    js(app.web, @"notice.dataset.source='human';showNotice(a2)",page);
    until(^BOOL { return alerts.deliveries == 3; }, @"another reply with the same title replaces the action");
    check(bell.rings == 2 && [alerts.latest.content.title isEqual:@"New message"] && !alerts.latest.content.sound,
          @"a human message keeps its own title without doubling the sound");
    [app openMessageNotification:superseded];
    check([js(app.web, @"new URL(location).searchParams.get('task')===a1",page) boolValue], @"stale alerts cannot open a different chat");
    [app showPersonal:nil];
    [app openMessageNotification:alerts.latest.identifier];
    until(^BOOL { return app.web.superview && !app.openingKey && [parameter(app.web.URL,@"task") isEqual:T2]; },
          @"a click returns to the verified host and opens the correct conversation");
    NSLog(@"PASS private and hosted message notifications, privacy, focus, deduplication and click-through");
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
    NSTask *server = app.personalServer;
    NSString *chatID = app.privateCatalog[0][@"id"];
    TestDesktop *second = launch(base, prefs, @"");
    second.resources = resources;
    second.state = app.state;
    [second showPersonal:nil];
    until(^BOOL { return second.window.attachedSheet != nil; }, @"a second copy reports the private chat conflict");
    check([second.privateChatError containsString:@"Another copy of Belltower"],
          [NSString stringWithFormat:@"identify the other copy, got %@", second.privateChatError]);
    check(server.running && app.personalPort && !second.personalServer && !second.personalPort,
          @"the warning leaves the first server running and closes the second");
    [app lockAccount];
    check(!alerts.latest && !app.noticeIDs.count, @"sign-out clears notifications and their actions");
    check(!app.personal && !app.directory.accountSubject && !app.privateCatalog.count &&
          !app.recentViews.count, @"sign-out clears private history and warm remote views");
    [app applicationWillTerminate:[NSNotification notificationWithName:NSApplicationWillTerminateNotification object:NSApp]];
    until(^BOOL { return !server.running; }, @"the private server exits with the app");
    [app.window orderOut:nil];
    [second.window endSheet:second.window.attachedSheet returnCode:NSAlertFirstButtonReturn];
    until(^BOOL {
        return second.personalPort && !second.personal.loading && second.privateCatalog.count &&
            [second.privateCatalog[0][@"id"] isEqual:chatID];
    }, @"Try Again reopens the original chat history after the first copy quits");
    NSTask *retried = second.personalServer;
    [second lockAccount];
    until(^BOOL { return !retried.running; }, @"the retried server stops on sign-out");
    [second.window orderOut:nil];
    NSLog(@"PASS duplicate private launch and retry with the same chat history");
    NSLog(@"PASS private first launch and provider setup in WebKit");

    // Use the bundled account helper and real ephemeral HTTPS session for the native gate.
    TestDesktop *signedApp = launch(base, prefs, @"0000-0000-0000-0001");
    signedApp.accountProfile = nil;
    [signedApp.directory useDeviceProfile:nil];
    signedApp.origin = NSProcessInfo.processInfo.environment[@"BELLTOWER_ACCOUNT_ORIGIN"];
    signedApp.resources = resources;
    signedApp.state = [[NSURL fileURLWithPath:profile] URLByAppendingPathComponent:@"Verified/WorkspaceHost"];
    [signedApp showPersonal:nil];
    check(!signedApp.personal && !signedApp.personalServer, @"no private view or server before verification");
    [signedApp runAccount:@"status"];
    until(^BOOL {
        return signedApp.personalPort && [signedApp.accountSubject isEqual:signedApp.account] &&
            !signedApp.personal.loading && [js(signedApp.personal, @"!!document.getElementById('draft-input')",page) boolValue];
    }, @"the verified session opens the real composer");
    NSURL *local = [NSURL URLWithString:@"https://127.0.0.1:17427/workspace"];
    NSURL *route = [NSURL URLWithString:[NSString stringWithFormat:@"https://router.example/connect/%@/workspace",
        [@"" stringByPaddingToLength:64 withString:@"c" startingAtIndex:0]]];
    [signedApp.directory setDeviceURL:local route:route];
    NSString *key = [signedApp.directory keyAt:local space:A];
    NSDictionary *snapshot = @{@"subject":@"local-owner", @"spaces":@[
        @{@"id":A, @"name":@"Private notes", @"owner":@"local-owner"}]};
    [signedApp.directory reconcile:snapshot at:local];
    [signedApp.directory updateCatalog:@[@{@"kind":@"dm", @"id":@"peer", @"title":@"Private peer", @"updated":@1}]
                                space:A at:local];
    [signedApp.directory visit:key task:nil peer:@"peer"];
    NSString *profileID = signedApp.accountProfile;
    check([directPeer([signedApp.directory entryURL:key]) isEqual:@"peer"], @"verified native profile owns device shortcuts");
    NSTask *verifiedServer = signedApp.personalServer;
    [signedApp signOut];
    until(^BOOL { return !signedApp.accountHelper && !verifiedServer.running; }, @"logout terminates the controller");
    [signedApp runAccount:@"status"];
    until(^BOOL { return !signedApp.accountHelper; }, @"signed-out status resolves");
    check(!signedApp.accountProfile && !signedApp.personal && !signedApp.personalServer, @"reopening requires sign-in");
    check(!signedApp.directory.entries.count && ![signedApp.directory deviceDestination:nil], @"locking hides device shortcuts and endpoint");
    [prefs setObject:@[@{@"name":@"Unscoped"}] forKey:@"deviceWorkspaces"];
    WorkspaceDirectory *restart = [[WorkspaceDirectory alloc] initWithOrigin:@"https://router.example" defaults:prefs];
    [restart useDeviceProfile:@"different-profile"];
    check(!restart.entries.count && ![restart entryURL:key], @"a new profile inherits no local folders or peer links");
    [restart setDeviceURL:local route:route];
    check([restart reconcile:snapshot at:local] && restart.entries.count == 1 &&
          !restart.entries.firstObject[@"catalog"] && !directPeer([restart entryURL:key]),
          @"a fresh host listing can restore a folder without another profile's titles or messages");
    [restart useDeviceProfile:profileID];
    [restart useAccount:nil];
    check([directPeer([restart entryURL:key]) isEqual:@"peer"] &&
          [restart.entries.firstObject[@"catalog"][0][@"title"] isEqual:@"Private peer"],
          @"the original profile restores device chats while the joined account is being checked");
    [prefs removeObjectForKey:@"deviceWorkspaces"];
    [signedApp.window orderOut:nil];
    NSLog(@"PASS native sign-in gate, profile binding and logout");
}

static void checkPreparation(NSString *base, NSUserDefaults *prefs) {
    TestDesktop *app = launch(base, prefs, @"");
    NSString *pin = [@"" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
    NSURL *route = [NSURL URLWithString:[NSString stringWithFormat:@"%@/connect/%@/workspace",app.origin,pin]];
    [app.directory reconcile:@{@"subject":@"person-a", @"spaces":@[
        @{@"id":B, @"owner":@"person-a", @"name":@"Discovered first"},
        @{@"id":A, @"owner":@"person-a", @"name":@"Last visited"}]} at:route];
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
          [app.recentViews.firstObject.workspaceKey isEqual:key] &&
          !parameter(app.recentViews.firstObject.URL, @"task") &&
          [parameter([app.directory entryURL:key], @"task") isEqual:T2],
          @"one background connection per host leaves the current screen and history alone");
    CFAbsoluteTime switchStart = CFAbsoluteTimeGetCurrent();
    [app switchWorkspace:key destination:[app.directory entryURL:key]];
    until(^BOOL { return app.web.superview && app.synced && !app.openingKey && [parameter(app.web.URL,@"task") isEqual:T2]; },
        @"recheck the requested chat before revealing a prepared connection");
    NSLog(@"Verified warm host selection in %.0f ms (WebKit fixture)", (CFAbsoluteTimeGetCurrent()-switchStart)*1000);
    check(documentLoads == before+1 && ![js(app.web, @"window.chatReads || 0", WKContentWorld.pageWorld) intValue],
        @"opening a verified chat reuses the prepared document without listing all chats");
    [app showPersonal:nil];
    [app.directory visit:key task:nil peer:@"person-b"];
    [app switchWorkspace:key destination:[app.directory entryURL:key]];
    until(^BOOL { return app.web.superview && app.synced && !app.openingKey && [directPeer(app.web.URL) isEqual:@"person-b"]; },
        @"a verified direct message selects its contact on the existing host page");
    check(documentLoads == before+1, @"switching from a chat to a direct message needs no new document");
    js(app.web, @"document.querySelector('#chats [data-id]').remove();"
               "window.refreshHostChats=async()=>{window.refreshed=true; openChat(null)};true", WKContentWorld.pageWorld);
    [app showPersonal:nil];
    [app.directory visit:key task:T1 peer:nil];
    [app switchWorkspace:key destination:[app.directory entryURL:key]];
    until(^BOOL { return app.web.superview && !app.openingKey && !app.web.URL.fragment.length &&
        [parameter(app.web.URL,@"task") isEqual:T1]; }, @"a newer chat opens after refreshing the verified list");
    check(documentLoads == before+1 && [js(app.web, @"window.refreshed", WKContentWorld.pageWorld) boolValue],
        @"a stale list does not force another host connection");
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
    js(app.web, @"window.fixtureAPI.json=()=>new Promise(()=>{});true", WKContentWorld.pageWorld);
    [app showPersonal:nil];
    [app switchWorkspace:key destination:[app.directory destination:key kind:@"chat" identifier:T2]];
    check(app.readingDirectory && app.switchTimer.valid, @"a detached host is being checked");
    [app.switchTimer fire];
    until(^BOOL { return app.web.superview && !app.openingKey && app.synced &&
        [parameter(app.web.URL,@"task") isEqual:T2]; }, @"a stalled background page reconnects to the requested chat");
    check(!app.switchTimer && documentLoads == before+3, @"one reconnect cancels the timeout");
    [app showPersonal:nil];
    [app switchWorkspace:key destination:[app.directory destination:key kind:@"new" identifier:nil]];
    [app.switchTimer fire];
    [app.switchTimer fire];
    check(app.onHome && !app.openingKey && !app.switchTimer && documentLoads == before+4,
        @"a second stall releases the UI and cannot loop");
    [app showPersonal:nil];
    app.origin = @"https://opensci.chat";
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
                            "#owned-hosts button')", page) boolValue] &&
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
    js(app.home, @"document.getElementById('directory-join').click();"
                  "const note=document.getElementById('link');note.value='https://example.org/invitation'", page);
    app.pendingAccount(@{@"subject":@"person-a"}, 200);
    app.pendingAccount = nil;
    check([js(app.home, @"note.value==='https://example.org/invitation' && !document.getElementById('join-page').hidden && document.querySelector('#workspace-list strong')?.textContent==='Prior lab'", page) boolValue]
          && app.onHome && !app.openingKey && documentLoads == before,
          @"verification restores the matching account’s shortcut without interrupting an invitation");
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

static void checkRoutedAccountChange(NSString *base, NSUserDefaults *prefs) {
    NSString *pin = [@"" stringByPaddingToLength:64 withString:@"a" startingAtIndex:0];
    for (NSNumber *fresh in @[@YES, @NO]) {
        TestDesktop *app = launch(base, prefs, @"person-a");
        app.accountSubject = app.account;
        NSString *url = [NSString stringWithFormat:@"%@/connect/%@/workspace?space=%@", app.origin, pin, A];
        [app join:url];
        until(^BOOL { return app.synced && [app.activeKey isEqual:url]; }, @"the native owner can open its routed chat");
        WKWebsiteDataStore *previous = app.remoteConfiguration.websiteDataStore;
        js(app.web, @"localStorage.account='person-b'", WKContentWorld.pageWorld);
        if (fresh.boolValue) {
            // An unavailable worker must not delay the router account check.
            [app.remoteConfiguration.userContentController addUserScript:[[WKUserScript alloc]
                initWithSource:@"window.fixtureAPI.json=()=>new Promise(()=>{})"
                injectionTime:WKUserScriptInjectionTimeAtDocumentEnd forMainFrameOnly:YES]];
            [app join:url];
        } else [app switchWorkspace:app.activeKey destination:app.web.URL];
        until(^BOOL { return !app.accountProfile; },
              @"a changed router sign-in must recheck the native account");
        check(!app.accountProfile && !app.directory.accountSubject && !app.directory.entries.count &&
              !app.recentViews.count && !app.activeKey && previous != app.remoteConfiguration.websiteDataStore,
              @"a new or cached routed page cannot combine a different ORCID with the native profile");
        [app.window orderOut:nil];
    }
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc == 3 && !strcmp(argv[1], "--claim-instance")) {
            NSError *error = nil;
            NSFileHandle *lock = claimInstance([NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[2]]], &error);
            return lock ? 0 : error ? EX_OSERR : EX_TEMPFAIL;
        }
        [NSApplication sharedApplication];
        NSURL *testSupport = [NSURL fileURLWithPath:[NSTemporaryDirectory() stringByAppendingPathComponent:NSUUID.UUID.UUIDString]];
        NSError *error = nil;
        NSFileHandle *lock = claimInstance(testSupport, &error);
        check(lock != nil, @"first launch claims this Mac profile");
        for (NSNumber *expected in @[@(EX_TEMPFAIL), @0]) {
            NSTask *copy = [NSTask new];
            copy.executableURL = [NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[0]]];
            copy.arguments = @[@"--claim-instance",testSupport.path];
            check([copy launchAndReturnError:&error], @"start a second process");
            [copy waitUntilExit];
            check(copy.terminationStatus == expected.intValue, @"another copy starts only once the first has quit");
            if (expected.intValue == EX_TEMPFAIL) [lock closeFile];
        }
        [NSFileManager.defaultManager removeItemAtURL:testSupport error:nil];
        NSLog(@"PASS single Mac instance and relaunch");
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
        checkRoutedAccountChange(base, prior);
        [prior removePersistentDomainForName:coldSuite];
        TestDesktop *app = launch(base, prefs, @"person-a");
        WKContentWorld *page = WKContentWorld.pageWorld;
        check([js(app.home, @"!document.getElementById('directory-page').hidden && !document.querySelector('textarea')",
                  page) boolValue], @"host management cannot present an alternate chat composer");
        js(app.home, @"document.getElementById('new-workspace').click()", page);
        check([js(app.home, @"!document.getElementById('new-page').hidden", page) boolValue],
              @"only an explicitly requested container asks for an optional name");
        js(app.home, @"document.querySelector('#new-page .back').click();document.getElementById('directory-join').click()", page);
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
                  @"!window.webkit?.messageHandlers?.commandLine && "
                  @"!!document.querySelector('#settings-general #command-line-tools') && "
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
        NSDictionary *running = @{@"stage" : @"local", @"workspace" : hostRoute, @"local":@"https://127.0.0.1:17427/workspace"};
        check([app canUseHost:NO] && ![app canUseHost:YES], @"a fresh Mac can start hosting but cannot reuse an unverified endpoint");
        [@"{\"subject\":\"0000-0000-0000-0001\"}" writeToURL:
            [app.state URLByAppendingPathComponent:@"desktop-principal.json"] atomically:YES encoding:NSUTF8StringEncoding error:NULL];
        app.accountSubject = @"0000-0000-0000-0002";
        [app publish:running];
        check(![app canUseHost:NO] && ![app.directory deviceDestination:nil] && !app.host[@"local"],
              @"a different native account cannot operate or reopen an existing device host");
        app.accountSubject = @"0000-0000-0000-0001";
        [app publish:running];
        app.accountSubject = nil;
        js(app.home, @"document.getElementById('new-workspace').click();document.getElementById('name').value='Shared container';"
                     "document.getElementById('create-form').requestSubmit()", page);
        until(
            ^BOOL {
                return [app.directory.entries.firstObject[@"name"] isEqual:@"Shared container"] &&
                       [app.activeKey hasSuffix:@"33333333-3333-4333-8333-333333333333"];
            },
            @"Shared hosting creates the first container directly");
        check([js(app.web, @"localStorage.createCalls", page) isEqual:@"1"], @"one create request");
        until(^BOOL { return app.web.shellReady && [app.web.URL.fragment isEqual:@"new-chat"] &&
             [js(app.web, @"document.getElementById('draft-input').value",page) isEqual:@""]; },
              @"container creation opens a blank chat on the requested host");
        check([app.web.URL.host isEqual:@"127.0.0.1"] && [app.directory.entries.firstObject[@"device"] boolValue],
              @"container uses the local host and device directory");
        js(app.web, @"document.getElementById('draft-input').value=localStorage.savedDraft='Existing local draft'", page);
        [app showHome:nil];
        js(app.home, @"document.querySelector('#home-settings-nav .back').click()", page);
        until(^BOOL { return !app.onHome && !app.openingKey && app.web.shellReady &&
            [app.web.URL.fragment isEqual:@"new-chat"]; }, @"Back returns to the same container");
        check([js(app.web, @"localStorage.createCalls", page) isEqual:@"1"], @"returning did not create a second container");
        check([js(app.web, @"document.getElementById('draft-input').value", page) isEqual:@"Existing local draft"], @"the existing local draft remains intact");
        [app switchWorkspace:keyA];
        until(^BOOL { return [app.activeKey isEqual:keyA] && !app.openingKey; }, @"returned to joined workspace");
        app.account = @"";
        js(app.web, @"window.fetch=async()=>new Response(null,{status:401});void 0", page);
        [app switchWorkspace:keyA destination:app.web.URL];
        until(^BOOL { return app.needsSignIn && app.directory.entries.count == 1; }, @"expired sign-in retains local workspace");
        app.account = @"person-a";
        [app checkJoinedAccount];
        until(^BOOL { return app.onHome && !app.needsSignIn && app.directory.entries.count; },
              @"renewing the signed-in account restores its host directory");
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
        [app showHomePage:@"directory" automatic:YES];
        check([js(app.home, @"!document.getElementById('directory-page').hidden && !document.getElementById('opening-status').textContent", page) boolValue]
              && app.onHome && !app.openingKey, @"automatic reopen waits for verification when the local host is stopped");
        app.pendingAccount(@{@"subject":@"person-a"}, 200);
        app.pendingAccount = nil;
        until(^BOOL { return !app.onHome && !app.openingKey && [app.activeKey isEqual:keyA] && [app.web.URL.fragment isEqual:@"new-chat"]; },
              @"a verified joined workspace automatically reopens for a new chat");
        app.accountSubject = @"0000-0000-0000-0001";
        [app publish:localHost];
        app.accountSubject = nil;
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
                                 "row.textContent.includes('Field laptop') && row.closest('tr').cells[3].textContent === 'Offline')",page) boolValue]; },
              @"a previously opened host is marked offline in the host list");
        check([js(app.home, @"(() => { const offline = [...document.querySelectorAll('#workspace-list button:disabled')];"
                             "return offline.length === 2 && ['Proof workshop','Combinatorics lab'].every(name=>offline.some(o=>o.closest('tr').textContent.includes(name))) && "
                             "document.querySelectorAll('#owned-hosts button:enabled').length===1; })()",page) boolValue],
              @"both offline containers are listed and the new host appears once");
        [app updateHostDirectory:@{@"subject":@"person-b", @"hosts":@[]} status:200];
        [app openOwnedHost:freshRoute];
        check(app.onHome && !app.ownedHosts.count, @"a different account cannot open a previous host choice");
        [app updateHostDirectory:@{@"subject":@"person-a", @"hosts":@[@{@"pin":freshPin,@"name":@"Lab Linux",@"online":@YES}]} status:200];
        [app drawDirectory];
        until(^BOOL { return [js(app.home, @"document.querySelector('#owned-hosts button:enabled')?.textContent.includes('Lab Linux')",page) boolValue]; },
              @"new host is a selectable destination");
        js(app.home, @"document.querySelector('#owned-hosts button:enabled').click()",page);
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
             "!document.querySelector('#owned-hosts button') && !document.getElementById('directory-page').textContent.includes('Proof workshop')";
        until(^BOOL { return [js(app.home, localOnly, page) boolValue]; },
              @"only local entries are available while account verification is pending");
        [app showHomePage:@"directory" automatic:YES];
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
        [again useDeviceProfile:app.accountProfile];
        [again signOut];
        check(again.entries.count == 1 && [again.entries[0][@"device"] boolValue], @"router sign-out keeps this profile's local navigation");
        [NSFileManager.defaultManager removeItemAtURL:app.state error:NULL];
        [prefs removePersistentDomainForName:suite];
        puts("PASS: A → B → A used one first-visit document load. Warm workspace and Home returns used zero. "
             "Chat, draft, revoked access, sign-in, first-host discovery, account switching, invitations and relaunch passed.");
    }
    return 0;
}
