// Run with test_messages.py. Use only the disposable loopback router and its pinned certificate.
#define main belltower_main
#import "main.m"
#undef main

static void check(BOOL ok, NSString *name) {
    if (!ok) { NSLog(@"FAIL %@", name); exit(1); }
}
static void until(BOOL (^predicate)(void), NSString *name) {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:20];
    while (!predicate()) {
        check(deadline.timeIntervalSinceNow > 0, name);
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.02]];
    }
}
static id runJS(WKWebView *view, NSString *script, WKContentWorld *world) {
    __block BOOL done = NO;
    __block id value = nil;
    [view evaluateJavaScript:script inFrame:nil inContentWorld:world completionHandler:^(id result, NSError *error) {
        check(!error, error.localizedDescription);
        value = result;
        done = YES;
    }];
    until(^BOOL { return done; }, script);
    return value;
}
static id js(WKWebView *view, NSString *script) {
    return runJS(view, script, WKContentWorld.pageWorld);
}

@interface MessagesFixture : Desktop
@property(nonatomic, strong) NSData *leaf;
@property(nonatomic) BOOL locked;
@end

@implementation MessagesFixture
- (void)runAccount:(NSString *)action { self.locked = YES; }
- (NSString *)resourceText:(NSString *)name {
    NSString *script = [super resourceText:name];
    if (![name isEqual:@"chat-directory.mjs"]) return script;
    // Inspect the real closed list only in the isolated native world.
    return [@"const attach = Element.prototype.attachShadow;"
             "Element.prototype.attachShadow = function(init) { const root = attach.call(this,init);"
             " if (this.id === 'chats') window.fixtureChats = root; return root; };\n"
             stringByAppendingString:script];
}
- (void)trust:(NSURLAuthenticationChallenge *)challenge
    reply:(void (^)(NSURLSessionAuthChallengeDisposition, NSURLCredential *))reply {
    NSURLProtectionSpace *space = challenge.protectionSpace;
    SecTrustRef trust = space.serverTrust;
    NSArray *chain = trust ? CFBridgingRelease(SecTrustCopyCertificateChain(trust)) : nil;
    if ([space.host isEqual:@"127.0.0.1"] && space.port == [NSURL URLWithString:self.origin].port.integerValue &&
        chain.count && [self.leaf isEqual:CFBridgingRelease(SecCertificateCopyData((__bridge SecCertificateRef)chain[0]))])
        reply(NSURLSessionAuthChallengeUseCredential, [NSURLCredential credentialForTrust:trust]);
    else reply(NSURLSessionAuthChallengeCancelAuthenticationChallenge, nil);
}
- (void)URLSession:(NSURLSession *)session didReceiveChallenge:(NSURLAuthenticationChallenge *)challenge
    completionHandler:(void (^)(NSURLSessionAuthChallengeDisposition, NSURLCredential *))reply {
    [self trust:challenge reply:reply];
}
- (void)webView:(WKWebView *)view didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge
    completionHandler:(void (^)(NSURLSessionAuthChallengeDisposition, NSURLCredential *))reply {
    [self trust:challenge reply:reply];
}
@end

int main(int argc, const char **argv) {
    @autoreleasepool {
        // The fixture must never ask for access to an existing Keychain item.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        check(SecKeychainSetUserInteractionAllowed(false) == errSecSuccess, @"disable Keychain prompts");
#pragma clang diagnostic pop
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSDictionary *input = [NSJSONSerialization JSONObjectWithData:NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile
            options:0 error:NULL];
        MessagesFixture *app = [MessagesFixture new];
        app.origin = input[@"origin"];
        app.leaf = [[NSData alloc] initWithBase64EncodedString:input[@"leaf"] options:0];
        app.accountProfile = input[@"profile"];
        app.accountSubject = input[@"subject"];
        app.resources = NSBundle.mainBundle.resourceURL;
        app.navigationWorld = [WKContentWorld worldWithName:@"Belltower workspace navigation"];
        app.directory = [[WorkspaceDirectory alloc] initWithOrigin:app.origin defaults:NSUserDefaults.standardUserDefaults];
        [app.directory useDeviceProfile:app.accountProfile];
        app.privateCatalog = @[@{@"id":NSUUID.UUID.UUIDString, @"title":@"Private analysis", @"kind":@"chat", @"updated":@1000}];
        app.notificationScript = [app resourceText:@"message-notifications.js"];
        app.commandLineScript = [app resourceText:@"command-line.js"];
        app.remoteConfiguration = [WKWebViewConfiguration new];
        app.remoteConfiguration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        app.content = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 1000, 680)];
        app.window = [[NSWindow alloc] initWithContentRect:app.content.frame styleMask:NSWindowStyleMaskTitled
            backing:NSBackingStoreBuffered defer:NO];
        app.window.contentView = app.content;
        [app.window orderBack:nil];
        WKWebViewConfiguration *personal = [WKWebViewConfiguration new];
        personal.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        app.personal = [[WKWebView alloc] initWithFrame:app.content.bounds configuration:personal];
        app.personalPort = @8111;
        [app.personal loadHTMLString:@"<button id=new-chat onclick='this.textContent=\"Opened\"'>New chat</button>"
            "<script>window.renderConversationDirectory=entries=>window.entries=entries</script>"
            baseURL:[NSURL URLWithString:@"http://127.0.0.1:8111/workspace"]];
        [app display:app.personal];
        NSURL *origin = [NSURL URLWithString:app.origin];
        check([origin.host isEqual:@"127.0.0.1"] && [origin.scheme isEqual:@"https"], @"loopback only");
        NSHTTPCookie *login = [NSHTTPCookie cookiesWithResponseHeaderFields:@{@"Set-Cookie":input[@"cookie"]} forURL:origin].firstObject;
        __block BOOL ready = NO;
        [app.remoteConfiguration.websiteDataStore.httpCookieStore setCookie:login completionHandler:^{ ready = YES; }];
        until(^BOOL { return ready; }, @"fixture session");
        [app checkJoinedAccount];
        until(^BOOL { return app.messages.URL && !app.messages.loading; }, @"resume checks the account without opening a host");
        check(app.personal.superview && !app.messages.superview, @"background sync leaves the draft alone");
        if (![input[@"resume"] boolValue]) {
            [app directoryAction:@{@"action":@"messages", @"id":@""}];
            until(^BOOL { return !!app.messages.superview; }, @"new contact opens without a host");
        }
        until(^BOOL { return app.accountCatalog.count == 1; }, @"Saved appears in the shared directory");
        NSString *room = app.accountCatalog.firstObject[@"id"];
        until(^BOOL { return [js(app.personal, @"window.entries?.find(e=>e.key==='account')?.catalog[0]?.id") isEqual:room]; },
            @"account rooms appear in private chat without a host");
        if ([input[@"resume"] boolValue]) {
            [app directoryAction:@{@"action":@"messages", @"id":room}];
        } else {
            until(^BOOL { return [js(app.messages, @"document.getElementById('new-contact')?.getClientRects().length > 0") boolValue]; },
                @"a new conversation offers people and existing chats");
            [app directoryAction:@{@"action":@"messages", @"id":room}];
        }
        until(^BOOL { return app.messages.superview && [app.messages.URL.fragment isEqual:room]; }, @"opens the selected room");
        WKWebView *view = app.messages;
        check([app canNotifyFrom:view] && ![app canNotifyFrom:[WKWebView new]], @"only the loaded messaging view can notify");
        check([runJS(view, @"typeof window.openMessageNotification === 'function'",app.navigationWorld) boolValue],
              @"shared notification handling in the isolated world");
        check(view.configuration.websiteDataStore.persistent && !app.remoteConfiguration.websiteDataStore.persistent &&
              view.configuration.websiteDataStore != app.personal.configuration.websiteDataStore, @"dedicated persistent store");
        check([js(view, @"!window.webkit?.messageHandlers?.personal && !window.webkit?.messageHandlers?.desktop && "
            "!window.webkit?.messageHandlers?.commandLine && !window.webkit?.messageHandlers?.workspaceNavigation && "
            "!window.webkit?.messageHandlers?.messageNotification && !window.webkit?.messageHandlers?.accountNavigation && !document.querySelector('#chats').shadowRoot && "
            "!document.querySelector('iframe') && !document.body.innerText.includes('Private analysis') && "
            "document.cookie.includes('__Host-opensci-view=') && !document.cookie.includes('__Host-opensci-route=')")
            boolValue], @"no native bridge or credential in JavaScript");
        until(^BOOL { return [runJS(view, @"window.fixtureChats?.textContent.includes('Private analysis')",app.navigationWorld) boolValue]; },
            @"the same directory shows private work on account chats");
        until(^BOOL {
            return [js(view, @"!!document.querySelector('#message-input:enabled')?.offsetWidth") boolValue]; },
              @"Saved messages available");
        js(view, @"document.getElementById('show-details').click()");
        check([js(view, @"!document.getElementById('details').hidden && !document.getElementById('browser-empty').hidden && "
                        "document.querySelector('[data-page=terminal]').hidden") boolValue], @"hostless browser has no terminal");
        js(view, @"document.getElementById('settings').click()");
        check([js(view, @"document.querySelectorAll('.settings-nav a').length===4 && !!document.getElementById('command-line-tools')")
                 boolValue], @"shared settings with Mac tools");
        [app showWorkspaces:nil];
        until(^BOOL { return [view.URL.fragment isEqual:@"settings/workspaces"]; }, @"Hosts opens here");
        js(view, @"document.querySelector('#personal-provider-keys').click()");
        until(^BOOL { return [js(view, @"!document.querySelector('#settings-keys').hidden && "
            "document.getElementById('key-location').textContent.includes('Connect a host')") boolValue]; }, @"API keys without a host");
        if ([input[@"resume"] boolValue]) [app goBack:nil];
        else js(view, @"document.querySelector('#leave-settings').click()");
        until(^BOOL { return [view.URL.fragment isEqual:room]; }, @"Back to the selected conversation");
        js(view, @"document.getElementById('show-details').click()");
        if ([input[@"resume"] boolValue]) {
            until(^BOOL { return [js(view, @"document.getElementById('thread').innerText.includes('Sage')") boolValue]; },
                @"same approved device decrypts history after restart");
        } else {
            js(view, @"const field=document.querySelector('#message-input');field.value='Sage';"
                "field.dispatchEvent(new Event('input'));document.querySelector('#send-message').click()");
            until(^BOOL { return [js(view, @"document.getElementById('thread').innerText.includes('Sage') && "
                "!Object.keys(localStorage).some(k=>k.startsWith('opensci.outbox.'))") boolValue]; }, @"Saved message delivered");
        }
        check(![js(app.personal, @"JSON.stringify(window.entries).includes('Sage')") boolValue], @"no message text in navigation");
        NSString *workspace = [NSString stringWithFormat:@"%@/connect/%@/workspace#new-chat", app.origin, app.accountProfile];
        check(![app messagesURL:[NSURL URLWithString:workspace] mainFrame:NO] &&
              ![app messagesURL:[NSURL URLWithString:workspace] mainFrame:YES] &&
              ![app messagesURL:[NSURL URLWithString:@"https://127.0.0.1/connect/messages"] mainFrame:YES] &&
              ![app messagesURL:[NSURL URLWithString:@"https://other.example/connect/messages"] mainFrame:YES],
              @"only the trusted origin and frame routes");
        js(view, @"document.querySelector('#new-chat').click()");
        check(!!view.superview, @"a synthetic click cannot navigate to private work");
        runJS(view, @"void webkit.messageHandlers.accountNavigation.postMessage({action:'home'})",app.navigationWorld);
        until(^BOOL { return app.personal.superview && [js(app.personal, @"document.querySelector('#new-chat').textContent") isEqual:@"Opened"]; },
            @"New chat opens a personal draft");
        [app openMessages:room];
        until(^BOOL { return !!view.superview; }, @"reopen the same chat after router verification");
        if ([input[@"resume"] boolValue]) {
            js(view, @"document.querySelector('#signout button').click()");
        } else {
            [app goBack:nil];
            app.accountSubject = @"different-account";
            [app openMessages:room];
        }
        until(^BOOL { return app.locked; }, @"account mismatch or explicit logout locks the app");
        check(!app.messages && !app.accountProfile && !view.superview && !app.accountCatalog, @"old page and directory detached");
        __block BOOL cleared = NO;
        [view.configuration.websiteDataStore.httpCookieStore getAllCookies:^(NSArray *cookies) {
            check(!cookies.count, @"sign-out clears session cookies");
            cleared = YES;
        }];
        until(^BOOL { return cleared; }, @"clear cookies");
        if ([input[@"resume"] boolValue]) {
            __block BOOL clean = NO;
            [view.configuration.websiteDataStore removeDataOfTypes:WKWebsiteDataStore.allWebsiteDataTypes
                modifiedSince:NSDate.distantPast completionHandler:^{ clean = YES; }];
            until(^BOOL { return clean; }, @"clear fixture storage");
        }
    }
    return 0;
}
