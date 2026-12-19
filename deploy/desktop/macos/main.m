#import <Cocoa/Cocoa.h>
#import <fcntl.h>
#import <os/log.h>
#import <sysexits.h>
#import <WebKit/WebKit.h>
#import <UserNotifications/UserNotifications.h>
#import "CommandLineTools.h"
#import "SatherDock.h"
#import "WorkspaceDirectory.h"

// Only a workspace that the host has authorized can be resumed in place.
@interface WorkspaceWebView : WKWebView
@property(nonatomic, copy) NSString *workspaceKey, *subject;
@property(nonatomic) BOOL shellReady;
@property(nonatomic, strong) WKNavigation *preparation;
@property(nonatomic) BOOL device;
@end
@implementation WorkspaceWebView
@end

// Host controls belong to the bundled home. A separate WebKit world handles conversation navigation.
@interface Desktop : NSObject <NSApplicationDelegate, NSWindowDelegate, UNUserNotificationCenterDelegate, WKScriptMessageHandler,
                               WKNavigationDelegate, WKUIDelegate, WKDownloadDelegate, WKScriptMessageHandlerWithReply, NSURLSessionTaskDelegate>
@property(nonatomic, strong) NSWindow *window;
@property(nonatomic, strong) NSFileHandle *instanceLock;
@property(nonatomic, strong) NSView *content;
@property(nonatomic, strong) WKWebView *home;
@property(nonatomic, strong) WKWebView *personal;
@property(nonatomic, strong) WKWebView *messages;
@property(nonatomic, weak) NSView *messagesStatus;
@property(nonatomic, copy) NSString *messagesConnection;
@property(nonatomic, copy) NSString *messagesTarget;
@property(nonatomic, copy) NSArray<NSDictionary *> *accountCatalog;
@property(nonatomic, copy) NSArray<NSDictionary *> *privateCatalog;
@property(nonatomic, strong) NSTask *accountHelper;
@property(nonatomic, copy) NSString *accountProfile, *accountSubject;

@property(nonatomic, strong) NSTask *personalServer;
@property(nonatomic, strong) NSNumber *personalPort;
@property(nonatomic, weak) NSTextField *preparingLabel;
@property(nonatomic) BOOL returnToPersonal;
@property(nonatomic, strong) WorkspaceWebView *web;
@property(nonatomic, strong) NSURLSession *directorySession;
@property(nonatomic, strong) WKWebViewConfiguration *remoteConfiguration;
@property(nonatomic, strong) WKWebViewConfiguration *deviceConfiguration;
@property(nonatomic, strong) NSMutableArray<WorkspaceWebView *> *recentViews;
@property(nonatomic, copy) NSString *openingKey;
@property(nonatomic, strong) NSTimer *switchTimer;
@property(nonatomic) NSTimeInterval switchStarted;
@property(nonatomic, strong) NSURL *openingDestination;
@property(nonatomic, strong) NSButton *back, *browser;
@property(nonatomic, strong) NSStackView *bar;
@property(nonatomic, strong) NSURL *resources, *state, *homeFile, *pendingURL;
@property(nonatomic, copy) NSDictionary *host;
@property(nonatomic, copy) NSString *origin;
@property(nonatomic, strong) WorkspaceDirectory *directory;
@property(nonatomic, strong) WKContentWorld *navigationWorld;
@property(nonatomic, strong) UNUserNotificationCenter *notifications;
@property(nonatomic, strong) SatherDock *dock;
@property(nonatomic) NSTimeInterval bellUntil;
@property(nonatomic, weak) WKWebView *strikingView;
@property(nonatomic, strong) NSMapTable<WKWebView *, NSString *> *noticeIDs;
@property(nonatomic, copy) NSString *openingNotice;
@property(nonatomic, copy) NSString *workspaceScript, *commandLineScript, *notificationScript, *activeKey, *createName, *restoreTask,
    *restorePeer;
@property(nonatomic, copy) NSArray *members;
@property(nonatomic, strong) NSURL *localDestination;
@property(nonatomic, strong) WKNavigation *requestedNavigation, *currentNavigation;
@property(nonatomic) NSUInteger documentRevision;
@property(nonatomic) NSUInteger accountCheck;
@property(nonatomic, copy) NSArray<NSDictionary *> *ownedHosts;
@property(nonatomic, copy) NSString *ownedHostSubject;
@property(nonatomic, copy) NSDictionary *joinedStatus;
@property(nonatomic) BOOL discovered, documentReady, readingDirectory, synced, checkedAccount;
@property(nonatomic) BOOL needsSignIn;
@property(nonatomic) BOOL busy, waitingForHost, onHome, checking;
@property(nonatomic) BOOL explicitConversation;
@end

static NSString *parameter(NSURL *url, NSString *name) {
    if (!url)
        return nil;
    for (NSURLQueryItem *item in [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO]
             .queryItems)
        if ([item.name isEqual:name])
            return item.value;
    return nil;
}

static NSString *fragmentOf(NSURL *url) {
    return [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO].fragment ?: @"";
}
static NSString *directPeer(NSURL *url) {
    NSString *fragment = fragmentOf(url);
    return [fragment hasPrefix:@"dm/"] ? [fragment substringFromIndex:3] : nil;
}

// Launch Services normally reuses the running bundle. Also serialize direct
// executable launches and copies at different paths before either opens a UI.
static NSFileHandle *claimInstance(NSURL *folder, NSError **error) {
    if (![NSFileManager.defaultManager createDirectoryAtURL:folder withIntermediateDirectories:YES
        attributes:@{NSFilePosixPermissions:@0700} error:error]) return nil;
    NSURL *path = [folder URLByAppendingPathComponent:@"Belltower.lock"];
    int fd = open(path.fileSystemRepresentation, O_RDWR | O_CREAT | O_EXLOCK | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC, 0600);
    if (fd >= 0) return [[NSFileHandle alloc] initWithFileDescriptor:fd closeOnDealloc:YES];
    int code = errno;
    if (code != EWOULDBLOCK) *error = [NSError errorWithDomain:NSPOSIXErrorDomain code:code userInfo:nil];
    return nil;
}

@implementation Desktop
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    NSURL *support = [NSFileManager.defaultManager URLsForDirectory:NSApplicationSupportDirectory
                                                          inDomains:NSUserDomainMask].firstObject;
    NSError *error = nil;
    self.instanceLock = claimInstance([support URLByAppendingPathComponent:@"OpenSci"], &error);
    NSRunningApplication *current = NSRunningApplication.currentApplication;
    for (NSRunningApplication *other in [NSRunningApplication runningApplicationsWithBundleIdentifier:NSBundle.mainBundle.bundleIdentifier]) {
        if (other.processIdentifier == current.processIdentifier || other.terminated) continue;
        // Older installed builds do not hold the app lock yet.
        if (self.instanceLock && (!other.finishedLaunching || [other.launchDate compare:current.launchDate] != NSOrderedAscending)) continue;
        if (self.pendingURL && other.bundleURL) {
            [NSWorkspace.sharedWorkspace openURLs:@[self.pendingURL] withApplicationAtURL:other.bundleURL
                configuration:NSWorkspaceOpenConfiguration.configuration
                completionHandler:^(NSRunningApplication *running, NSError *failure) {
                    dispatch_async(dispatch_get_main_queue(), ^{
                        if (failure) {
                            NSAlert *alert = [NSAlert new];
                            alert.messageText = @"Couldn’t open the link in Belltower";
                            alert.informativeText = @"Quit the running copy of Belltower and open the link again.";
                            [alert runModal];
                        }
                        [NSApp terminate:nil];
                    });
                }];
        } else {
            [other activateWithOptions:NSApplicationActivateAllWindows];
            [NSApp terminate:nil];
        }
        return;
    }
    if (!self.instanceLock) {
        if (error) [[NSAlert alertWithError:error] runModal];
        [NSApp terminate:nil];
        return;
    }
    self.resources = NSBundle.mainBundle.resourceURL;
    self.dock = [[SatherDock alloc] initWithResources:self.resources];
    [self.dock start];
    NSData *manifest =
        [NSData dataWithContentsOfURL:[self.resources URLByAppendingPathComponent:@"runtime.json"]];
    self.origin = [NSJSONSerialization JSONObjectWithData:manifest options:0 error:NULL][@"origin"];
    self.directory = [[WorkspaceDirectory alloc] initWithOrigin:self.origin
                                                       defaults:NSUserDefaults.standardUserDefaults];
    self.navigationWorld = [WKContentWorld worldWithName:@"Belltower workspace navigation"];
    self.workspaceScript = [self resourceText:@"workspace.js"];
    self.commandLineScript = [self resourceText:@"command-line.js"];
    self.notificationScript = [self resourceText:@"message-notifications.js"];
    self.notifications = UNUserNotificationCenter.currentNotificationCenter;
    self.notifications.delegate = self;
    [self clearMessageNotifications];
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
    self.bar = bar;
    bar.spacing = 8;
    bar.edgeInsets = NSEdgeInsetsMake(7, 12, 7, 12);
    bar.orientation = NSUserInterfaceLayoutOrientationHorizontal;
    NSButton *homeButton = [NSButton buttonWithTitle:@"Hosts" target:self action:@selector(showWorkspaces:)];
    [bar addArrangedSubview:homeButton];
    [bar addArrangedSubview:[NSButton buttonWithTitle:@"This Mac" target:self action:@selector(returnToMac:)]];
    self.back = [NSButton buttonWithTitle:@"Back" target:self action:@selector(goBack:)];
    [bar addArrangedSubview:self.back];
    self.browser = [NSButton buttonWithTitle:@"Open in Browser" target:self action:@selector(inBrowser:)];
    [bar addArrangedSubview:self.browser];
    self.content = [NSView new];
    NSStackView *column = [NSStackView stackViewWithViews:@[ bar, self.content ]];
    column.orientation = NSUserInterfaceLayoutOrientationVertical;
    column.alignment = NSLayoutAttributeLeading;
    column.spacing = 0;
    column.translatesAutoresizingMaskIntoConstraints = NO;
    [root addSubview:column];
    [NSLayoutConstraint activateConstraints:@[
        [column.topAnchor constraintEqualToAnchor:root.topAnchor],
        [column.bottomAnchor constraintEqualToAnchor:root.bottomAnchor],
        [column.leadingAnchor constraintEqualToAnchor:root.leadingAnchor],
        [column.trailingAnchor constraintEqualToAnchor:root.trailingAnchor],
        [self.content.widthAnchor constraintEqualToAnchor:column.widthAnchor]
    ]];
    WKWebViewConfiguration *local = [WKWebViewConfiguration new];
    local.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    [local.userContentController addScriptMessageHandler:self name:@"desktop"];
    self.home = [[WKWebView alloc] initWithFrame:NSZeroRect configuration:local];
    self.home.navigationDelegate = self;
    WKWebViewConfiguration *remote = [WKWebViewConfiguration new];
    [self addDesktopScripts:remote];
    remote.applicationNameForUserAgent = @"BelltowerDesktop/2";
    [remote.userContentController addScriptMessageHandler:self
                                             contentWorld:self.navigationWorld
                                                     name:@"workspaceNavigation"];
    [remote.userContentController
        addUserScript:[[WKUserScript alloc] initWithSource:[[self resourceText:@"chat-directory.mjs"]
                                                            stringByAppendingString:[self resourceText:@"navigation.js"]]
                                             injectionTime:WKUserScriptInjectionTimeAtDocumentEnd
                                          forMainFrameOnly:YES
                                            inContentWorld:self.navigationWorld]];
    remote.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    self.remoteConfiguration = remote;
    self.deviceConfiguration = [remote copy];
    self.deviceConfiguration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    [self useWorkspaceView:[self makeWorkspaceView]];
    [self.home loadFileURL:self.homeFile
        allowingReadAccessToURL:self.homeFile.URLByDeletingLastPathComponent];
    [self runAccount:@"status"];
    [self.window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [NSTimer scheduledTimerWithTimeInterval:30 repeats:YES block:^(NSTimer *timer) {
        if (NSApp.active && self.accountProfile && self.directory.accountSubject) [self refreshHostPresence];
    }];
    [NSTimer scheduledTimerWithTimeInterval:3
                                    repeats:YES
                                      block:^(NSTimer *timer) {
                                        if (!self.accountProfile) return;
                                        if (self.onHome || self.waitingForHost)
                                            [self refresh];
                                        if (!self.personal.superview && !self.synced)
                                            [self readDirectory];
                                      }];
}
// Use the same sign-in as the CLI. The private pipe never enters the page's JavaScript world.
- (void)loginPanel:(NSString *)message {
    self.bar.hidden = YES;
    self.onHome = NO;
    for (NSView *v in self.content.subviews.copy) [v removeFromSuperview];
    NSTextField *title = [NSTextField labelWithString:@"Welcome to Belltower"];
    title.font = [NSFont systemFontOfSize:26 weight:NSFontWeightSemibold];
    NSTextField *note = [NSTextField wrappingLabelWithString:message];
    note.alignment = NSTextAlignmentCenter;
    note.textColor = NSColor.secondaryLabelColor;
    note.selectable = YES;
    NSButton *button = [NSButton buttonWithTitle:self.accountHelper ? @"Cancel" : @"Sign in with ORCID"
        target:self action:@selector(loginButton:)];
    button.enabled = !self.accountHelper || [self.accountHelper.arguments.lastObject isEqual:@"login"];
    button.controlSize = NSControlSizeLarge;
    button.keyEquivalent = self.accountHelper ? @"\033" : @"\r";
    button.bezelColor = [NSColor colorWithSRGBRed:0.16 green:0.32 blue:0.26 alpha:1];
    NSStackView *stack = [NSStackView stackViewWithViews:@[title, note, button]];
    NSImageView *mark = self.dock.loginMark;
    if (mark) [stack insertArrangedSubview:mark atIndex:0];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.spacing = 18;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [self.content addSubview:stack];
    [NSLayoutConstraint activateConstraints:@[
        [stack.centerXAnchor constraintEqualToAnchor:self.content.centerXAnchor],
        [stack.centerYAnchor constraintEqualToAnchor:self.content.centerYAnchor],
        [note.widthAnchor constraintEqualToConstant:400]
    ]];
    [self.window makeFirstResponder:button];
}
- (void)loginButton:(id)sender {
    if (self.accountHelper) {
        [[(NSPipe *)self.accountHelper.standardInput fileHandleForWriting] closeFile];
        self.accountHelper = nil;
        [self loginPanel:@"Sign in with ORCID in your browser to start chatting."];
    } else [self runAccount:@"login"];
}
- (void)lockAccount {
    [self clearMessageNotifications];
    [self closeMessages];
    self.messagesTarget = nil;
    [self markOpening:nil];
    [self.directorySession invalidateAndCancel];
    self.directorySession = nil;
    ++self.accountCheck;
    self.accountSubject = self.accountProfile = nil;
    [self.directory useDeviceProfile:nil];
    self.deviceConfiguration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    self.host = nil;
    self.discovered = self.waitingForHost = NO;
    self.createName = nil;
    [self stopPersonalServer];
    [self.personal.configuration.userContentController removeScriptMessageHandlerForName:@"personal"
        contentWorld:WKContentWorld.pageWorld];
    [self.personal stopLoading];
    self.personal = nil;
    self.privateCatalog = nil;
    self.ownedHosts = @[];
    self.ownedHostSubject = nil;
    self.remoteConfiguration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    self.activeKey = self.restoreTask = self.restorePeer = nil;
    self.localDestination = nil;
    [self.web stopLoading];
    [self.directory signOut];
    [self useWorkspaceView:[self makeWorkspaceView]];
    [self.recentViews removeAllObjects];
    [self loginPanel:@"Sign in with ORCID in your browser to start chatting."];
}
- (void)runAccount:(NSString *)action {
    if (self.accountHelper) return;
    NSTask *task = [NSTask new];
    task.executableURL = [self.resources.URLByDeletingLastPathComponent URLByAppendingPathComponent:@"MacOS/bt-server"];
    task.arguments = @[@"--desktop-account", action];
    task.standardInput = [NSPipe pipe];
    NSPipe *output = [NSPipe pipe];
    task.standardOutput = output;
    NSMutableDictionary *env = [NSProcessInfo.processInfo.environment mutableCopy];
    env[@"BELLTOWER_ACCOUNT_ORIGIN"] = self.origin;
    task.environment = env;
    if (![task launchAndReturnError:NULL]) {
        [self loginPanel:@"Could not open Belltower’s sign-in service. Reopen the app and try again."];
        return;
    }
    self.accountHelper = task;
    [self loginPanel:[action isEqual:@"logout"] ? @"Signing out…" : @"Checking your OpenSci session…"];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSFileHandle *pipe = output.fileHandleForReading;
        NSMutableData *line = [NSMutableData data];
        NSDictionary *result = nil;
        while (line.length < 8192) {
            NSData *byte = [pipe readDataOfLength:1];
            if (!byte.length) break;
            if (*(const char *)byte.bytes != '\n') { [line appendData:byte]; continue; }
            NSDictionary *packet = [NSJSONSerialization JSONObjectWithData:line options:0 error:NULL];
            [line setLength:0];
            if (!packet[@"url"]) { result = packet; break; }
            dispatch_async(dispatch_get_main_queue(), ^{
                if (self.accountHelper != task) return;
                NSString *link = packet[@"url"];
                if (![link hasPrefix:[self.origin stringByAppendingString:@"/connect/device#"]]) return;
                [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:link]];
                [self loginPanel:[NSString stringWithFormat:@"Finish signing in with ORCID in your browser.\nApprove only the code %@", packet[@"code"]]];
            });
        }
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self.accountHelper != task) return;
            if (![result[@"cookie"] isKindOfClass:NSString.class] || [result[@"profile"] length] != 64) {
                self.accountHelper = nil;
                [self loginPanel:result[@"signedOut"] ? @"Sign in with ORCID in your browser to start chatting." :
                    @"Couldn’t verify your account. Check your connection and try again."];
                return;
            }
            NSHTTPCookie *cookie = [NSHTTPCookie cookiesWithResponseHeaderFields:@{@"Set-Cookie":result[@"cookie"]}
                forURL:[NSURL URLWithString:self.origin]].firstObject;
            if (![cookie.name isEqual:@"__Host-opensci-route"] || !cookie.secure || !cookie.HTTPOnly) {
                self.accountHelper = nil;
                [self loginPanel:@"OpenSci could not start a secure session. Try signing in again."];
                return;
            }
            [self.remoteConfiguration.websiteDataStore.httpCookieStore setCookie:cookie completionHandler:^{
                if (self.accountHelper != task) return;
                self.accountHelper = nil;
                self.accountProfile = result[@"profile"];
                self.accountSubject = result[@"subject"];
                [self.directory useDeviceProfile:self.accountProfile];
                [self.notifications requestAuthorizationWithOptions:UNAuthorizationOptionAlert | UNAuthorizationOptionSound
                    completionHandler:^(BOOL granted, NSError *error) {
                        // The in-app bell works independently of macOS permissions.
                        if (error) os_log_error(OS_LOG_DEFAULT, "Could not request message notifications");
                    }];
                if (self.pendingURL) {
                    NSURL *url = self.pendingURL;
                    self.pendingURL = nil;
                    [self join:url.absoluteString];
                } else [self showPersonal:nil];
            }];
        });
    });
}
- (void)signOut {
    [self lockAccount];
    [self runAccount:@"logout"];
}
// Private work never loads the routed navigation scripts or enters the host directory.
- (BOOL)personalURL:(NSURL *)url {
    return [url.scheme isEqual:@"http"] && [url.host isEqual:@"127.0.0.1"] &&
           [url.port isEqual:self.personalPort] && [url.path isEqual:@"/workspace"] && !url.user && !url.password;
}
- (void)returnToMac:(id)sender { [self showPersonal:nil]; }
- (void)showPersonal:(id)sender {
    if (!self.accountProfile) return;
    [self recordChat];
    [self markOpening:nil];
    self.waitingForHost = NO;
    self.createName = nil;
    self.localDestination = nil;
    ++self.accountCheck;
    if (self.web.URL || self.web.isLoading) [self useWorkspaceView:[self makeWorkspaceView]];
    if (self.personal) {
        [self display:self.personal];
        [self drawDirectory];
        [self.personal evaluateJavaScript:@"void window.refreshPrivateChat?.()" completionHandler:nil];
        if (sender) [self.personal evaluateJavaScript:@"document.getElementById('new-chat')?.click()" completionHandler:nil];
        return;
    }
    WKWebViewConfiguration *config = [WKWebViewConfiguration new];
    [self addDesktopScripts:config];
    config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    [config.userContentController addScriptMessageHandlerWithReply:self
        contentWorld:WKContentWorld.pageWorld name:@"personal"];
    self.personal = [[WKWebView alloc] initWithFrame:self.content.bounds configuration:config];
    self.personal.navigationDelegate = self;
    self.personal.UIDelegate = self;
    [self display:self.personal];
    // The sign-in cookie is already installed. Discover and prepare hosts in
    // parallel with starting the private server and loading its chat UI.
    [self checkJoinedAccount];
    NSURL *project = [NSFileManager.defaultManager.homeDirectoryForCurrentUser
                      URLByAppendingPathComponent:@"Belltower" isDirectory:YES];
    NSURL *data = [self.state.URLByDeletingLastPathComponent URLByAppendingPathComponent:@"Personal" isDirectory:YES];
    NSURL *program = [self.resources.URLByDeletingLastPathComponent URLByAppendingPathComponent:@"MacOS/bt-server"];
    project = [project URLByAppendingPathComponent:self.accountProfile isDirectory:YES];
    data = [data URLByAppendingPathComponent:self.accountProfile isDirectory:YES];
    [self startPersonalServer:program project:project data:data];
}
- (void)personalFailure:(NSString *)reason {
    BOOL visible = self.personal.superview != nil;
    [self.personal.configuration.userContentController removeScriptMessageHandlerForName:@"personal"
        contentWorld:WKContentWorld.pageWorld];
    self.personal = nil;
    self.privateCatalog = nil;
    self.personalPort = nil;
    [self stopPersonalServer];
    if (!visible) return;
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"Couldn’t open private chat";
    alert.informativeText = reason;
    [alert addButtonWithTitle:@"Try Again"];
    [alert addButtonWithTitle:@"Remote Hosts"];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse response) {
        if (response == NSAlertFirstButtonReturn) [self showPersonal:nil];
        else [self showHomePage:@"directory" automatic:NO];
    }];
}
- (NSMutableDictionary *)controllerEnvironment {
    NSMutableDictionary *env = [NSProcessInfo.processInfo.environment mutableCopy];
    env[@"BELLTOWER_ACCOUNT_ORIGIN"] = self.origin;
    env[@"PATH"] = [NSString stringWithFormat:@"/Applications/Docker.app/Contents/Resources/bin:/opt/homebrew/bin:/usr/local/bin:%@/.docker/bin:%@",
                              NSHomeDirectory(), env[@"PATH"] ?: @"/usr/bin:/bin"];
    return env;
}
- (void)startPersonalServer:(NSURL *)program project:(NSURL *)project data:(NSURL *)data {
    NSError *error = nil;
    for (NSURL *dir in @[project, data]) {
        if (![NSFileManager.defaultManager createDirectoryAtURL:dir withIntermediateDirectories:YES
              attributes:@{NSFilePosixPermissions:@0700} error:&error]) {
            [self personalFailure:error.localizedDescription];
            return;
        }
    }
    NSTask *task = [NSTask new];
    task.executableURL = program;
    task.currentDirectoryURL = project;
    task.arguments = @[@"--desktop", @"--database", [data URLByAppendingPathComponent:@"belltower.sqlite"].path];
    NSMutableDictionary *env = [self controllerEnvironment];
    env[@"BT_CONTAINER_STATE"] = self.state.path;
    env[@"BELLTOWER_SERVICE_CONFIG"] = @"1";
    env[@"BELLTOWER_DATA_DIR"] = [self.resources URLByAppendingPathComponent:@"data"].path;
    task.environment = env;
    NSPipe *ready = [NSPipe pipe];
    task.standardInput = [NSPipe pipe]; // EOF also stops the child if the app crashes.
    task.standardOutput = ready;
    task.terminationHandler = ^(NSTask *finished) {
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self.personalServer != finished) return;
            if (finished.terminationReason == NSTaskTerminationReasonExit && finished.terminationStatus == EX_NOPERM) {
                [self lockAccount];
                [self runAccount:@"status"];
                return;
            }
            if (finished.terminationReason == NSTaskTerminationReasonExit && finished.terminationStatus == EX_TEMPFAIL) {
                [self personalFailure:@"Another copy of Belltower has your private chats open. Quit that copy with ⌘Q, then choose Try Again here."];
                return;
            }
            [self personalFailure:@"The local server stopped. Check that your Belltower configuration and chat history are accessible."];
        });
    };
    self.personalServer = task;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        if (self.personalServer != task || self.personalPort || !task.running) return;
        NSTextField *note = [NSTextField wrappingLabelWithString:
            @"Preparing private folders… The first setup can take a few minutes."];
        note.textColor = NSColor.secondaryLabelColor;
        note.alignment = NSTextAlignmentCenter;
        note.translatesAutoresizingMaskIntoConstraints = NO;
        [self.personal addSubview:note];
        [NSLayoutConstraint activateConstraints:@[
            [note.centerXAnchor constraintEqualToAnchor:self.personal.centerXAnchor],
            [note.centerYAnchor constraintEqualToAnchor:self.personal.centerYAnchor],
            [note.widthAnchor constraintLessThanOrEqualToAnchor:self.personal.widthAnchor multiplier:0.8]
        ]];
        self.preparingLabel = note;
    });
    if (![task launchAndReturnError:&error]) {
        [self personalFailure:error.localizedDescription];
        return;
    }
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSFileHandle *pipe = ready.fileHandleForReading;
        NSMutableData *line = [NSMutableData data];
        while (line.length < 256) {
            NSData *byte = [pipe readDataOfLength:1];
            if (!byte.length) return; // Let the termination handler report the server's exit status.
            if (*(const char *)byte.bytes == '\n') break;
            [line appendData:byte];
        }
        NSDictionary *hello = line.length ? [NSJSONSerialization JSONObjectWithData:line options:0 error:NULL] : nil;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self.personalServer != task) return;
            NSNumber *port = hello[@"port"];
            NSString *secret = hello[@"secret"];
            if (!port.unsignedShortValue || !secret.length) {
                if (task.running) [task terminate];
                return;
            }
            [self.preparingLabel removeFromSuperview];
            self.personalPort = port;
            NSURL *url = [NSURL URLWithString:[NSString stringWithFormat:@"http://127.0.0.1:%@/workspace#new-chat", port]];
            NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:url];
            [request setValue:secret forHTTPHeaderField:@"X-Belltower-Launch"];
            [self.personal loadRequest:request];
        });
    });
}
- (void)applicationWillTerminate:(NSNotification *)notification {
    [self.dock stop];
    [self clearMessageNotifications];
    [self.directorySession invalidateAndCancel];
    [self stopPersonalServer];
}
- (void)stopPersonalServer {
    NSTask *task = self.personalServer;
    self.personalServer = nil;
    self.personalPort = nil;
    [self.preparingLabel removeFromSuperview];
    [[(NSPipe *)task.standardInput fileHandleForWriting] closeFile];
}
- (void)addDesktopScripts:(WKWebViewConfiguration *)config {
    // Background pages still need their usual chat updates and host handshakes.
    if (@available(macOS 14.0, *))
        config.preferences.inactiveSchedulingPolicy = WKInactiveSchedulingPolicyThrottle;
    [self addCommandLineSettings:config];
    [config.userContentController addScriptMessageHandler:self contentWorld:self.navigationWorld name:@"messageNotification"];
    [config.userContentController addUserScript:[[WKUserScript alloc] initWithSource:self.notificationScript
        injectionTime:WKUserScriptInjectionTimeAtDocumentEnd forMainFrameOnly:YES inContentWorld:self.navigationWorld]];
}
- (void)addCommandLineSettings:(WKWebViewConfiguration *)config {
    [config.userContentController addScriptMessageHandlerWithReply:self
        contentWorld:self.navigationWorld name:@"commandLine"];
    [config.userContentController addUserScript:[[WKUserScript alloc] initWithSource:self.commandLineScript
        injectionTime:WKUserScriptInjectionTimeAtDocumentEnd forMainFrameOnly:YES inContentWorld:self.navigationWorld]];
}
- (BOOL)verifiedWorkspaceView:(WorkspaceWebView *)view {
    if (!view.workspaceKey || view.preparation || (!view.device && ![view.subject isEqual:self.directory.accountSubject])) return NO;
    if (view == self.web) return self.synced && [view.workspaceKey isEqual:self.activeKey];
    return [self.recentViews containsObject:view] && view.shellReady && !view.loading &&
        [[self.directory route:view.URL] isEqual:[self.directory route:[NSURL URLWithString:view.workspaceKey]]];
}
- (BOOL)canNotifyFrom:(WKWebView *)view {
    if (!self.accountProfile || !view) return NO;
    if (view == self.messages) return self.messagesConnection.length && self.accountCatalog &&
        [self messagesURL:view.URL mainFrame:YES];
    if (view == self.personal) return [self personalURL:view.URL];
    return [view isKindOfClass:WorkspaceWebView.class] && [self verifiedWorkspaceView:(WorkspaceWebView *)view];
}
- (void)clearMessageNotifications {
    [self.noticeIDs removeAllObjects];
    [self.notifications removeAllPendingNotificationRequests];
    [self.notifications removeAllDeliveredNotifications];
}
- (BOOL)chatWindowInFront {
    return NSApp.active && self.window.visible && !self.window.miniaturized;
}
- (void)messageNotification:(WKScriptMessage *)message {
    WKWebView *view = message.webView;
    NSURL *url = message.frameInfo.request.URL;
    if (!message.frameInfo.mainFrame || ![message.world isEqual:self.navigationWorld] ||
        ![message.body isKindOfClass:NSString.class] || ![self canNotifyFrom:view] ||
        !(view == self.messages ? [self messagesURL:url mainFrame:YES] : view == self.personal ? [self personalURL:url] :
          [[self.directory route:url] isEqual:[self.directory route:view.URL]])) return;

    // Each page has one current notice. Retire the previous action as soon as
    // the message is read, dismissed or superseded. Never persist a chat URL.
    BOOL agent = [message.body hasPrefix:@"agent:"];
    NSString *identifier = agent ? [message.body substringFromIndex:6] : message.body;
    NSString *previous = [self.noticeIDs objectForKey:view];
    if (identifier.length && (![[NSUUID alloc] initWithUUIDString:identifier] || [identifier isEqual:previous])) return;
    if (previous) {
        [self.noticeIDs removeObjectForKey:view];
        [self.notifications removePendingNotificationRequestsWithIdentifiers:@[previous]];
        [self.notifications removeDeliveredNotificationsWithIdentifiers:@[previous]];
    }
    if (!identifier.length || self.chatWindowInFront) return;
    if (!self.noticeIDs) self.noticeIDs = NSMapTable.weakToStrongObjectsMapTable;
    [self.noticeIDs setObject:identifier forKey:view];
    // An action can expire while checking permission or during the bell's
    // lead-in. Recheck its origin and focus immediately before delivery.
    BOOL (^eligible)(void) = ^BOOL {
        return [[self.noticeIDs objectForKey:view] isEqual:identifier] &&
               !self.chatWindowInFront && [self canNotifyFrom:view];
    };
    void (^deliver)(UNNotificationSound *) = ^(UNNotificationSound *sound) {
        if (!eligible()) return;
        UNMutableNotificationContent *content = [UNMutableNotificationContent new];
        content.title = agent ? @"Task complete" : @"New message";
        content.sound = sound;
        [self.notifications addNotificationRequest:[UNNotificationRequest requestWithIdentifier:identifier
            content:content trigger:nil] withCompletionHandler:nil];
    };
    if (!agent) {
        deliver(NSProcessInfo.processInfo.systemUptime < self.bellUntil ? nil : UNNotificationSound.defaultSound);
        return;
    }
    [self.notifications getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        dispatch_async(dispatch_get_main_queue(), ^{
            if (!eligible() || settings.authorizationStatus == UNAuthorizationStatusDenied ||
                settings.authorizationStatus == UNAuthorizationStatusNotDetermined) return;
            double now = NSProcessInfo.processInfo.systemUptime;
            if (settings.authorizationStatus != UNAuthorizationStatusAuthorized) {
                deliver(nil);
                return;
            }
            // One swing across connected hosts. If this page replaces its
            // pending action before the strike, the newest action inherits it.
            if (now >= self.bellUntil) {
                self.strikingView = view;
                self.bellUntil = now + 1.25;
                [self.dock ring];
            }
            double lead = self.bellUntil - 1.05 - now;
            if (lead <= 0 || view != self.strikingView) {
                deliver(nil);
                return;
            }
            // Let Notification Center enforce sound preferences, Focus and mute.
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(lead * NSEC_PER_SEC)), dispatch_get_main_queue(), ^{
                deliver(settings.soundSetting == UNNotificationSettingEnabled ?
                    [UNNotificationSound soundNamed:@"Sather-Light.wav"] : nil);
            });
        });
    }];
}
- (void)openMessageNotification:(NSString *)identifier {
    for (WKWebView *view in self.noticeIDs) {
        if (![[self.noticeIDs objectForKey:view] isEqual:identifier] || ![self canNotifyFrom:view]) continue;
        if (view == self.messages) {
            // Reopen through the verified account path, even for a background page.
            [view callAsyncJavaScript:@"return document.getElementById('message-notice')?.dataset.room"
                arguments:@{} inFrame:nil inContentWorld:self.navigationWorld
                completionHandler:^(id room, NSError *error) {
                    if (view == self.messages && [[self.noticeIDs objectForKey:view] isEqual:identifier] &&
                        [room isKindOfClass:NSString.class] && [[NSUUID alloc] initWithUUIDString:room])
                        [self openMessages:room];
                }];
            return;
        }
        if (!view.superview && view != self.personal) {
            // Revalidate this host before asking its own notice to open the chat.
            NSString *key = ((WorkspaceWebView *)view).workspaceKey;
            if (![self.directory entryURL:key]) return;
            [self switchWorkspace:key destination:view.URL];
            if ([self.openingKey isEqual:key]) self.openingNotice = identifier;
            return;
        }
        if (!view.superview) [self showPersonal:nil];
        [view callAsyncJavaScript:@"window.openMessageNotification?.(id)"
            arguments:@{@"id":identifier} inFrame:nil inContentWorld:self.navigationWorld completionHandler:nil];
        break;
    }
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
 didReceiveNotificationResponse:(UNNotificationResponse *)response
          withCompletionHandler:(void (^)(void))completion {
    dispatch_async(dispatch_get_main_queue(), ^{
        if ([response.actionIdentifier isEqual:UNNotificationDefaultActionIdentifier]) {
            [self openMessageNotification:response.notification.request.identifier];
            [self.window makeKeyAndOrderFront:nil];
            [NSApp activateIgnoringOtherApps:YES];
        }
        completion();
    });
}
- (NSURL *)commandLineHome {
    return NSFileManager.defaultManager.homeDirectoryForCurrentUser;
}
- (void)commandLineRequest:(WKScriptMessage *)message reply:(void (^)(id, NSString *))reply {
    WKWebView *view = message.webView;
    NSURL *url = message.frameInfo.request.URL;
    BOOL personal = view == self.personal && [self personalURL:url] && [self personalURL:view.URL];
    BOOL hosted = view == self.web && [[self.directory route:url] isEqual:[self.directory route:view.URL]];
    BOOL messages = view == self.messages && [self messagesURL:url mainFrame:YES] && [self messagesURL:view.URL mainFrame:YES];
    if (!self.accountProfile || !message.frameInfo.mainFrame || ![message.world isEqual:self.navigationWorld] ||
        view != self.content.subviews.lastObject || !(personal || hosted || messages) ||
        !([message.body isEqual:@"status"] || [message.body isEqual:@"install"])) {
        reply(nil, @"Open Settings in the active Belltower window.");
        return;
    }
    NSURL *home = self.commandLineHome;
    NSDictionary *status = BTCommandLineTools(self.resources, home, NO);
    if (![message.body isEqual:@"install"] || ![status[@"state"] isEqual:@"available"] || self.window.attachedSheet) {
        reply(status, nil);
        return;
    }
    // A web document never grants permission to write to the Mac.
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"Install command-line tools on this Mac?";
    alert.informativeText = @"Link belltower and bt-record in ~/.local/bin to this app. They’ll update with the app. Existing commands and shell settings stay unchanged.";
    [alert addButtonWithTitle:@"Install"];
    [alert addButtonWithTitle:@"Cancel"];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse response) {
        BOOL approved = response == NSAlertFirstButtonReturn && view == self.content.subviews.lastObject;
        reply(approved ? BTCommandLineTools(self.resources, home, YES) : status, nil);
    }];
}
- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)message
                 replyHandler:(void (^)(id, NSString *))reply {
    if ([message.name isEqual:@"commandLine"]) {
        [self commandLineRequest:message reply:reply];
        return;
    }
    BOOL catalog = [message.body isKindOfClass:NSDictionary.class] && [message.body[@"action"] isEqual:@"privateCatalog"];
    if (message.webView != self.personal || (!self.personal.superview && !catalog) || !message.frameInfo.mainFrame ||
        ![self personalURL:message.frameInfo.request.URL]) {
        reply(nil, @"Open your private chat first.");
        return;
    }
    if ([message.body isKindOfClass:NSDictionary.class]) {
        NSDictionary *body = message.body;
        reply(@YES, nil);
        if (catalog && [body[@"items"] isKindOfClass:NSArray.class]) {
            self.privateCatalog = body[@"items"];
            [self drawDirectory];
        } else if ([body[@"action"] isEqual:@"ready"]) {
            [self drawDirectory];
        } else [self directoryAction:body];
    } else if ([message.body isEqual:@"folder"]) {
        NSOpenPanel *panel = NSOpenPanel.openPanel;
        panel.canChooseFiles = NO;
        panel.canChooseDirectories = YES;
        panel.canCreateDirectories = YES;
        panel.prompt = @"Use Folder";
        [panel beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result) {
            reply(result == NSModalResponseOK ? panel.URL.path : nil, nil);
        }];
    } else reply(nil, @"Unknown action.");
}
- (NSString *)resourceText:(NSString *)name {
    return [NSString stringWithContentsOfURL:[self.resources URLByAppendingPathComponent:name]
                                    encoding:NSUTF8StringEncoding
                                       error:NULL];
}
- (WorkspaceWebView *)makeWorkspaceView {
    return [[WorkspaceWebView alloc] initWithFrame:self.content.bounds configuration:self.remoteConfiguration];
}
- (WorkspaceWebView *)viewForURL:(NSURL *)url {
    if (![self.directory isDeviceURL:url]) return [self makeWorkspaceView];
    WorkspaceWebView *view = [[WorkspaceWebView alloc] initWithFrame:self.content.bounds
                                                       configuration:self.deviceConfiguration];
    view.device = YES;
    return view;
}
- (void)useWorkspaceView:(WorkspaceWebView *)next {
    if (!self.recentViews)
        self.recentViews = [NSMutableArray new];
    [self.recentViews removeObject:next];
    WKNavigation *preparation = next.preparation;
    next.preparation = nil;
    if (next != self.web) {
        WorkspaceWebView *old = self.web;
        [old removeObserver:self forKeyPath:@"URL"];
        if (old.workspaceKey && old.shellReady && !old.loading) {
            for (WorkspaceWebView *view in self.recentViews.copy)
                if ([view.workspaceKey isEqual:old.workspaceKey])
                    [self.recentViews removeObject:view];
            [self.recentViews addObject:old];
            // Bound the number of live WebKit pages and their workspace subscriptions.
            if (self.recentViews.count > 2)
                [self.recentViews removeObjectAtIndex:0];
        }
        self.web = next;
        next.navigationDelegate = self;
        next.UIDelegate = self;
        [next addObserver:self forKeyPath:@"URL" options:NSKeyValueObservingOptionNew context:NULL];
    }
    self.documentRevision++;
    self.requestedNavigation = nil;
    self.currentNavigation = preparation;
    self.activeKey = nil;
    self.members = nil;
    self.synced = self.readingDirectory = self.checkedAccount = NO;
    self.documentReady = next.workspaceKey && next.URL && !next.loading;
}
- (void)markOpening:(NSString *)key {
    [self.switchTimer invalidate];
    self.switchTimer = nil;
    self.openingKey = key;
    self.openingNotice = nil;
    if (key) self.switchStarted = NSProcessInfo.processInfo.systemUptime;
    if (!key) self.openingDestination = nil;
    NSDictionary *args = @{@"key" : key ?: @""};
    [self.home callAsyncJavaScript:@"window.setOpening?.(key)" arguments:args inFrame:nil
                   inContentWorld:WKContentWorld.pageWorld completionHandler:nil];
    NSView *visible = self.content.subviews.lastObject;
    if (visible == self.personal || visible == self.messages || [visible isKindOfClass:WorkspaceWebView.class])
        [(WKWebView *)visible callAsyncJavaScript:@"window.setWorkspaceOpening?.(key)" arguments:args
                  inFrame:nil inContentWorld:visible == self.personal ? WKContentWorld.pageWorld : self.navigationWorld
                  completionHandler:nil];
}
// WebKit's own timers may stop while a page is offscreen. Bound the wait
// on the main run loop. Only retry a read-only destination, never a turn.
- (void)watchSwitch:(NSURL *)url cached:(BOOL)cached {
    [self.switchTimer invalidate];
    __weak Desktop *owner = self;
    self.switchTimer = [NSTimer scheduledTimerWithTimeInterval:cached ? 3 : 12 repeats:NO block:^(NSTimer *timer) {
        Desktop *app = owner;
        if (!app.openingKey || timer != app.switchTimer) return;
        if (cached && !app.synced && [app.directory entryURL:app.openingKey]) {
            // Retain a previously visited page's draft. A stalled speculative
            // page has no user content and should never be offered again.
            if (!app.web.shellReady) [app.web stopLoading];
            [app useWorkspaceView:[app viewForURL:url]];
            [app loadRoute:url];
            return;
        }
        ++app.documentRevision;
        app.web.workspaceKey = nil;
        [app.web stopLoading];
        [app showHome:nil];
        [app showError:@"The host didn’t respond. Choose it again to reconnect."];
    }];
}
- (void)revealWorkspace {
    if (!self.openingKey || !self.web.shellReady || !self.synced || ![self.activeKey isEqual:self.openingKey])
        return;
    NSString *notice = self.openingNotice;
    [self markOpening:nil];
    [self display:self.web];
    os_log_info(OS_LOG_DEFAULT, "Belltower host selection verified in %.0f ms",
                1000 * (NSProcessInfo.processInfo.systemUptime - self.switchStarted));
    self.bar.hidden = YES;
    if ([fragmentOf(self.web.URL) isEqual:@"new-chat"]) [self focusDraft];
    [self recordChat];
    if (notice && [[self.noticeIDs objectForKey:self.web] isEqual:notice]) [self openMessageNotification:notice];
}
- (void)focusDraft {
    [self.window makeFirstResponder:self.web];
    [self.web evaluateJavaScript:@"if (location.hash === '#new-chat' && !document.querySelector('dialog[open]')) "
                                   "document.getElementById('draft-input')?.focus({preventScroll:true})"
               completionHandler:nil];
}
- (void)display:(NSView *)view {
    if (!self.accountProfile) return;
    for (NSView *v in self.content.subviews.copy)
        [v removeFromSuperview];
    view.frame = self.content.bounds;
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [self.content addSubview:view];
    [self.window makeFirstResponder:view];
    self.onHome = (view == self.home);
    self.bar.hidden = view != self.web;
}
- (void)showHomePage:(NSString *)page automatic:(BOOL)automatic {
    if (!self.accountProfile) return;
    if (!self.onHome && !self.inMessages) self.returnToPersonal = self.personal.superview != nil;
    [self recordChat];
    [self markOpening:nil];
    self.explicitConversation = NO;
    self.createName = nil;
    self.waitingForHost = NO;
    self.localDestination = nil;
    [self display:self.home];
    [self checkJoinedAccount];
    [self.home callAsyncJavaScript:@"window.showPage?.(page, automatic, preferred)"
                        arguments:@{@"page":page, @"automatic":@(automatic), @"preferred":self.activeKey ?: @""}
                          inFrame:nil inContentWorld:WKContentWorld.pageWorld completionHandler:nil];
    [self refresh];
}
- (void)startChatHome:(id)sender {
    if (self.personal.superview) { [self showPersonal:sender]; return; }
    if (self.inMessages) { [self showPersonal:self]; return; }
    if (self.onHome && self.returnToPersonal) { [self showPersonal:nil]; return; }
    if (!self.onHome && !self.openingKey && self.web.shellReady && self.activeKey &&
        [self.web.workspaceKey isEqual:self.activeKey]) {
        if (self.web.superview && [fragmentOf(self.web.URL) isEqual:@"new-chat"])
            [self focusDraft];
        else
            [self switchWorkspace:self.activeKey destination:[self.directory destination:self.activeKey kind:@"new" identifier:nil]];
        return;
    }
    [self showHomePage:@"directory" automatic:YES];
}
- (void)showHome:(id)sender { [self showHomePage:@"directory" automatic:NO]; }
- (void)showWorkspaces:(id)sender {
    WKWebView *view = self.messages.superview ? self.messages : self.personal.superview ? self.personal : self.web;
    if (self.messagesStatus.superview || self.onHome || (view == self.web && (!self.activeKey || !self.web.shellReady))) {
        [self showHomePage:@"directory" automatic:NO];
        return;
    }
    [view evaluateJavaScript:@"(() => { const link=document.querySelector('a[href=\"#settings/workspaces\"]');"
                                 "if (!link) return false; if(document.getElementById('settings-page').hidden) document.getElementById('settings').click();"
                                 "link.click(); return true; })()"
               completionHandler:^(id opened, NSError *error) {
                   if (view.superview && ![opened boolValue]) [self showHomePage:@"directory" automatic:NO];
               }];
}
- (void)signInFromDirectory {
    [self lockAccount];
    [self runAccount:@"login"];
}
- (void)checkJoinedAccount {
    NSArray *known = self.directory.entries;
    // Both Home and the active device sidebar must drop stale shortcuts before a recheck.
    [self.directory useAccount:nil];
    [self drawDirectory];
    NSUInteger check = ++self.accountCheck;
    [self fetchJoinedAccount:known reply:^(NSDictionary *body, NSInteger status) {
        if (check != self.accountCheck || (!self.onHome && !self.web.device && !self.personal.superview && !self.inMessages)) return;
        [self updateHostDirectory:body status:status];
        [self drawDirectory];
        if (self.personal.superview && status == 200) [self prepareConnections];
    }];
}
- (void)fetchJoinedAccount:(NSArray *)known reply:(void (^)(NSDictionary *, NSInteger))reply {
    WKWebsiteDataStore *store = self.remoteConfiguration.websiteDataStore;
    [self fetchRouterAccount:known reply:^(NSDictionary *body, NSInteger status, NSHTTPCookie *login) {
        reply(body, status);
        // Reuse the verified account response. Resume never enrolls a device
        // or opens a room. A later sign-in owns a different WebKit store.
        if (status == 200 && !self.messages && !self.inMessages && store == self.remoteConfiguration.websiteDataStore &&
            [self.accountSubject isEqual:body[@"subject"]] && [self.directory.accountSubject isEqual:self.accountSubject])
            [self loadMessages:@"resume" account:body login:login];
    }];
}
// No account response obtained by forwarding the session elsewhere is valid.
- (void)URLSession:(NSURLSession *)session task:(NSURLSessionTask *)task
    willPerformHTTPRedirection:(NSHTTPURLResponse *)response newRequest:(NSURLRequest *)request
    completionHandler:(void (^)(NSURLRequest *))completion {
    completion(nil);
}
- (void)fetchRouterAccount:(NSArray *)known reply:(void (^)(NSDictionary *, NSInteger, NSHTTPCookie *))reply {
    NSMutableOrderedSet *pins = [NSMutableOrderedSet new];
    for (NSDictionary *entry in known) {
        NSURL *route = [self.directory workspaceURL:entry[@"route"]];
        if (route && ![entry[@"device"] boolValue] && pins.count < 64)
            [pins addObject:route.URLByDeletingLastPathComponent.lastPathComponent];
    }
    NSString *query = pins.count ? [@"?known=" stringByAppendingString:[pins.array componentsJoinedByString:@","]] : @"";
    NSURL *url = [NSURL URLWithString:[self.origin stringByAppendingFormat:@"/connect/desktop/account%@", query]];
    [self.remoteConfiguration.websiteDataStore.httpCookieStore getAllCookies:^(NSArray<NSHTTPCookie *> *cookies) {
        NSHTTPCookie *login = nil;
        for (NSHTTPCookie *cookie in cookies)
            if ([cookie.name isEqual:@"__Host-opensci-route"] && [cookie.domain isEqual:url.host] &&
                cookie.secure && (!cookie.expiresDate || cookie.expiresDate.timeIntervalSinceNow > 0)) login = cookie;
        if (!login) { reply(nil, 401, nil); return; }
        // Reuse the connection, never a prior account's cookies or response.
        if (!self.directorySession) {
            NSURLSessionConfiguration *config = NSURLSessionConfiguration.ephemeralSessionConfiguration;
            config.HTTPShouldSetCookies = NO;
            config.HTTPCookieStorage = nil;
            config.URLCache = nil;
            config.URLCredentialStorage = nil;
            config.timeoutIntervalForRequest = 5;
            self.directorySession = [NSURLSession sessionWithConfiguration:config delegate:self delegateQueue:nil];
        }
        NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:url];
        request.allHTTPHeaderFields = [NSHTTPCookie requestHeaderFieldsWithCookies:@[login]];
        [[self.directorySession dataTaskWithRequest:request completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {
            NSInteger status = [response.URL isEqual:url] ? [(NSHTTPURLResponse *)response statusCode] : 0;
            id body = status == 200 && data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL] : nil;
            dispatch_async(dispatch_get_main_queue(), ^{
                reply([body isKindOfClass:NSDictionary.class] ? body : nil, status, login);
            });
        }] resume];
    }];
}
// Fill unused cache slots only. Do not visit a chat, accept invitations or
// displace a draft. A prepared page still goes through readDirectory on use.
- (void)prepareConnections {
    NSString *subject = self.directory.accountSubject;
    if (!subject || ![subject isEqual:self.ownedHostSubject] || self.openingKey) return;
    NSMutableSet *available = [NSMutableSet set];
    for (NSDictionary *host in self.ownedHosts)
        if ([host[@"online"] boolValue]) [available addObject:host[@"route"]];
    NSMutableSet *warmKeys = [NSMutableSet set], *warmHosts = [NSMutableSet set];
    for (WorkspaceWebView *view in self.recentViews.copy) {
        NSString *route = [self.directory route:[NSURL URLWithString:view.workspaceKey]].absoluteString;
        if (view.preparation && ![available containsObject:route]) {
            [view stopLoading];
            [self.recentViews removeObject:view];
            continue;
        }
        if (route && view.workspaceKey) {
            [warmHosts addObject:route];
            [warmKeys addObject:view.workspaceKey];
        }
    }
    // A host's discovery order is unrelated to where the user works. Prefer
    // the last visited folder on each host, then fill spare slots with other
    // recently used folders on that machine. Never displace a user draft.
    NSMutableArray *choices = [NSMutableArray new], *secondary = [NSMutableArray new];
    NSSortDescriptor *recent = [NSSortDescriptor sortDescriptorWithKey:@"opened" ascending:NO];
    for (NSDictionary *entry in [self.navigationEntries sortedArrayUsingDescriptors:@[recent]]) {
        if ([entry[@"archived"] boolValue] || [entry[@"device"] boolValue] || [entry[@"chatOnly"] boolValue] ||
            ![available containsObject:entry[@"route"]] || [warmKeys containsObject:entry[@"key"]]) continue;
        if (![warmHosts containsObject:entry[@"route"]]) [choices addObject:entry];
        else if (entry[@"opened"] || [entry[@"hostFolders"] boolValue] || [entry[@"isolated"] boolValue]) [secondary addObject:entry];
        [warmHosts addObject:entry[@"route"]];
    }
    [choices addObjectsFromArray:secondary];
    for (NSDictionary *entry in choices) {
        if (self.recentViews.count >= 2) break;
        NSURL *url = [self.directory destination:entry[@"key"] kind:@"new" identifier:nil];
        if (!url || ![[self.directory route:url].absoluteString isEqual:entry[@"route"]]) continue;
        WorkspaceWebView *view = [self makeWorkspaceView];
        view.navigationDelegate = self;
        view.workspaceKey = entry[@"key"];
        view.subject = subject;
        view.preparation = [view loadRequest:[NSURLRequest requestWithURL:url]];
        if (view.preparation) [self.recentViews insertObject:view atIndex:0];
    }
}
- (void)pruneRecentViews {
    for (WorkspaceWebView *view in self.recentViews.copy) {
        // A pending account check hides shortcuts but does not revoke a warm draft.
        if (!view.device && !self.directory.accountSubject && !self.needsSignIn) continue;
        if ((!view.device && ![view.subject isEqual:self.directory.accountSubject]) ||
            ![self.directory entryURL:view.workspaceKey])
            [self.recentViews removeObject:view];
    }
}
// A router login can change in WebKit while the native profile stays open.
- (BOOL)acceptRouterSubject:(NSString *)subject {
    if (!self.accountSubject || [self.accountSubject isEqual:subject]) return YES;
    [self lockAccount];
    [self runAccount:@"status"];
    return NO;
}
- (void)updateHostDirectory:(NSDictionary *)body status:(NSInteger)status {
    if (!self.accountProfile) return;
    if ((status == 401 || status == 200) &&
        ![self acceptRouterSubject:(status == 401 ? nil : body[@"subject"])]) return;
    if (status == 200 && [body isKindOfClass:NSDictionary.class] &&
        [body[@"subject"] isKindOfClass:NSString.class] && [body[@"subject"] length]) {
        [self.directory useAccount:body[@"subject"]]; self.needsSignIn = NO;
        NSMutableArray *owned = [NSMutableArray new];
        for (id host in [body[@"hosts"] isKindOfClass:NSArray.class] ? body[@"hosts"] : @[]) {
            if (![host isKindOfClass:NSDictionary.class] || ![host[@"pin"] isKindOfClass:NSString.class] ||
                ![host[@"name"] isKindOfClass:NSString.class]) continue;
            NSURL *route = [self.directory workspaceURL:[NSString stringWithFormat:@"%@/connect/%@/workspace", self.origin, host[@"pin"]]];
            if (route) [owned addObject:@{@"route":route.absoluteString, @"name":host[@"name"], @"online":@([host[@"online"] isEqual:@YES])}];
        }
        NSMutableDictionary *statusByRoute = [NSMutableDictionary new];
        if ([body[@"online"] isKindOfClass:NSDictionary.class]) {
            for (NSString *pin in body[@"online"]) {
                if (![body[@"online"][pin] isKindOfClass:NSNumber.class]) continue;
                NSURL *url = [self.directory workspaceURL:[NSString stringWithFormat:@"%@/connect/%@/workspace", self.origin, pin]];
                if (url) statusByRoute[url.absoluteString] = body[@"online"][pin];
            }
        }
        self.joinedStatus = statusByRoute;
        self.ownedHosts = owned;
        self.ownedHostSubject = body[@"subject"];
    } else if (status == 401) {
        self.ownedHosts = @[];
        [self.directory signOut]; self.needsSignIn = YES;
    }
    [self pruneRecentViews];
}
- (void)refreshHostPresence {
    // Regaining focus can be the very click that opens the host picker. Keep
    // this account's verified choices visible while checking for changes.
    if (![self.accountSubject isEqual:self.directory.accountSubject] ||
        ![self.accountSubject isEqual:self.ownedHostSubject] || self.needsSignIn) {
        [self checkJoinedAccount];
        return;
    }
    NSUInteger check = ++self.accountCheck;
    [self fetchJoinedAccount:self.directory.entries reply:^(NSDictionary *body, NSInteger status) {
        if (check != self.accountCheck || !self.accountProfile || (status != 200 && status != 401)) return;
        NSArray *hosts = self.ownedHosts;
        NSDictionary *presence = self.joinedStatus;
        [self updateHostDirectory:body status:status];
        // Replacing a select while its native menu is open discards the click.
        if (self.accountProfile && (![hosts isEqual:self.ownedHosts] || ![presence isEqual:self.joinedStatus]))
            [self drawDirectory];
        if (self.personal.superview && status == 200) [self prepareConnections];
    }];
}
- (void)applicationDidBecomeActive:(NSNotification *)notification {
    if (self.accountProfile && (self.inMessages || self.onHome || self.web.device || self.personal.superview)) [self refreshHostPresence];
}
- (void)goBack:(id)sender {
    if (self.inMessages) {
        if ([self.messages.URL.fragment hasPrefix:@"settings/"] && self.messages.canGoBack)
            [self.messages goBack];
        else
            [self returnToChats:nil];
        return;
    }
    if (self.personal.superview) {
        if (self.personal.canGoBack) [self.personal goBack];
        return;
    }
    if (self.web.canGoBack)
        [self.web goBack];
    else
        [self showHome:nil];
}
- (void)showHosting:(id)sender {
    [self showHomePage:@"host" automatic:NO];
}
- (void)openOwnedHost:(NSString *)route {
    if (![self.ownedHostSubject isEqual:self.directory.accountSubject] || ![route isKindOfClass:NSString.class]) return;
    for (NSDictionary *host in self.ownedHosts) {
        if (![host[@"route"] isEqual:route]) continue;
        if ([host[@"online"] boolValue]) [self openWeb:[self.directory workspaceURL:[route stringByAppendingString:@"#new-chat"]]];
        else { [self showWorkspaces:nil]; [self showError:[host[@"name"] stringByAppendingString:@" is offline."]]; }
        return;
    }
}
- (void)openWeb:(NSURL *)url {
    if (!self.accountProfile) return;
    if (!url)
        return;
    [self markOpening:nil];
    if (self.web.workspaceKey || self.web.device != [self.directory isDeviceURL:url])
        [self useWorkspaceView:[self viewForURL:url]];
    [self display:self.web];
    [self loadRoute:url];
}
- (void)loadRoute:(NSURL *)url {
    if (self.web.device != [self.directory isDeviceURL:url])
        [self useWorkspaceView:[self viewForURL:url]];
    self.web.workspaceKey = self.web.subject = nil;
    self.web.shellReady = NO;
    self.documentReady = NO;
    self.documentRevision++;
    self.currentNavigation = nil;
    NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:url];
    if (self.web.device) {
        NSData *data = [NSData dataWithContentsOfURL:[self.state URLByAppendingPathComponent:@"desktop-device.json"]];
        NSString *token = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL][@"token"] : nil;
        if (![token isKindOfClass:NSString.class] || token.length != 43) {
            [self showHome:nil]; [self showError:@"Restart hosting to reconnect to this Mac."]; return;
        }
        [request setValue:[@"Bearer " stringByAppendingString:token] forHTTPHeaderField:@"Authorization"];
    }
    if (self.openingKey && !self.web.device) [self watchSwitch:url cached:NO];
    self.requestedNavigation = [self.web loadRequest:request];
}
- (void)loadWorkspaceTarget:(NSURL *)url {
    if (self.web.workspaceKey || self.content.subviews.lastObject == self.web)
        [self useWorkspaceView:[self viewForURL:url]];
    [self loadRoute:url];
}
- (void)join:(NSString *)text {
    NSURL *url = [self.directory workspaceURL:text];
    if (!url) {
        [self showHome:nil];
        [self.home
            evaluateJavaScript:@"window.joinError('Paste an OpenSci host invitation or chat link.')"
             completionHandler:nil];
        return;
    }
    self.waitingForHost = NO;
    self.explicitConversation = NO;
    self.createName = nil;
    self.restoreTask = nil;
    self.restorePeer = nil;
    self.localDestination = nil;
    [self openWeb:url];
}
- (void)application:(NSApplication *)app openURLs:(NSArray<NSURL *> *)urls {
    NSURL *u = urls.firstObject;
    if (!self.home || !self.accountProfile)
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
    if (self.personal.superview || self.inMessages) return;
    NSURL *u = [self.directory workspaceURL:self.web.URL.absoluteString];
    if (u)
        [NSWorkspace.sharedWorkspace openURL:u];
}
// A running local gateway can outlive a switch of the app's native login.
// Its principal is the installation owner's verified ORCID, independent of
// the actor used by a workspace page. An uninitialized host has no principal.
- (BOOL)canUseHost:(BOOL)running {
    NSURL *file = [self.state URLByAppendingPathComponent:@"desktop-principal.json"];
    NSError *error = nil;
    NSData *data = [NSData dataWithContentsOfURL:file options:0 error:&error];
    if (!data) return !running && [error.domain isEqual:NSCocoaErrorDomain] && error.code == NSFileReadNoSuchFileError;
    id principal = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    return [principal isKindOfClass:NSDictionary.class] && [self.accountSubject isEqual:principal[@"subject"]];
}
- (void)publish:(NSDictionary *)state {
    if (!state || (state[@"local"] && ![self canUseHost:YES])) {
        state = @{@"stage":@"error", @"message":@"Sign in with the ORCID account that owns this Mac host."};
        self.createName = nil;
    }
    self.host = state;
    NSURL *device = state[@"local"] ? [NSURL URLWithString:state[@"local"]] : nil;
    NSURL *publicRoute = [self.directory workspaceURL:state[@"workspace"]];
    [self.directory setDeviceURL:device route:publicRoute];
    [self.home callAsyncJavaScript:@"window.showHost(info)"
                         arguments:@{@"info" : state}
                           inFrame:nil
                    inContentWorld:WKContentWorld.pageWorld
                 completionHandler:nil];
    NSString *stage = state[@"stage"];
    if (self.waitingForHost && device) {
        self.waitingForHost = NO;
        NSURL *destination = [self.directory deviceDestination:self.localDestination];
        self.localDestination = nil;
        if (self.openingKey)
            [self loadWorkspaceTarget:destination];
        else
            [self openWeb:destination];
    } else if (self.waitingForHost && ([@[ @"error", @"stopped" ] containsObject:stage])) {
        self.waitingForHost = NO;
        [self markOpening:nil];
        [self display:self.home];
        [self.home evaluateJavaScript:@"window.showPage('host')" completionHandler:nil];
    } else if (!self.discovered && self.onHome && !self.web.URL && !self.web.isLoading &&
               !self.waitingForHost && !self.openingKey && [self.directory isDeviceURL:device]) {
        // Home chooses remote destinations from the verified directory.
        self.discovered = YES;
        [self loadRoute:device];
    }
}
// An archive affects only this signed-in profile's navigation. Keep the
// authoritative host catalog and membership intact so restoring is immediate.
- (NSString *)archiveKey {
    return [@"conversationArchive." stringByAppendingString:self.accountProfile ?: @""];
}
- (NSArray *)navigationEntries {
    NSDictionary *archive = [NSUserDefaults.standardUserDefaults dictionaryForKey:self.archiveKey];
    NSMutableArray *entries = [NSMutableArray new];
    for (NSDictionary *entry in self.directory.entries) {
        NSMutableDictionary *row = [entry mutableCopy];
        NSDictionary *saved = archive[entry[@"key"]];
        if (saved) [row addEntriesFromDictionary:saved];
        NSNumber *online = [self.ownedHostSubject isEqual:self.directory.accountSubject] ? self.joinedStatus[entry[@"route"]] : nil;
        if (online && ![entry[@"device"] boolValue]) row[@"online"] = online;
        [entries addObject:row];
    }
    return entries;
}
- (void)archiveEntry:(NSString *)key mode:(NSString *)mode {
    if (!self.accountProfile || ![key isKindOfClass:NSString.class]) return;
    NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
    NSMutableDictionary *archive = [[defaults dictionaryForKey:self.archiveKey] mutableCopy] ?: [NSMutableDictionary new];
    BOOL local = [key isEqual:@"private"];
    NSDictionary *entry = nil;
    for (NSDictionary *row in self.directory.entries)
        if ([row[@"key"] isEqual:key]) { entry = row; break; }
    if (!local && !entry) return;
    if ([mode isEqual:@"restore"]) [archive removeObjectForKey:key];
    else if ([mode isEqual:@"hide"] && !local && ![entry[@"native"] boolValue])
        archive[key] = @{@"archived":@YES};
    else if ([mode isEqual:@"chats"]) {
        NSMutableArray *ids = [NSMutableArray array];
        for (NSDictionary *item in (local ? self.privateCatalog : entry[@"catalog"]))
            if ([item[@"kind"] isEqual:@"chat"] && item[@"id"]) [ids addObject:item[@"id"]];
        if (ids.count) archive[key] = @{@"archivedChats":ids};
    } else return;
    [defaults setObject:archive forKey:self.archiveKey];
    [self drawDirectory];
}
- (void)drawDirectory {
    NSArray *entries = self.navigationEntries;
    NSArray *hosts = [self.ownedHostSubject isEqual:self.directory.accountSubject] ? self.ownedHosts ?: @[] : @[];
    NSArray *visible = [entries filteredArrayUsingPredicate:[NSPredicate predicateWithBlock:^BOOL(NSDictionary *row, NSDictionary *bindings) {
        return ![row[@"archived"] boolValue];
    }]];
    [self.home callAsyncJavaScript:@"window.showDirectory?.(entries, signedOut, hosts)"
                         arguments:@{@"entries" : visible, @"signedOut" : @(self.needsSignIn),
                                     @"hosts":hosts}
                           inFrame:nil
                    inContentWorld:WKContentWorld.pageWorld
                 completionHandler:nil];
    // Keep the private catalog in memory. Never deliver it to a hosted page's script world.
    entries = [@[@{@"key":@"private", @"name":@"This Mac", @"device":@YES,
                   @"archivedChats":[NSUserDefaults.standardUserDefaults dictionaryForKey:self.archiveKey][@"private"][@"archivedChats"] ?: @[],
                   @"catalog":self.privateCatalog ?: @[]}] arrayByAddingObjectsFromArray:entries];
    entries = [entries arrayByAddingObject:@{@"key":@"account", @"name":@"OpenSci", @"catalog":self.accountCatalog ?: @[]}];
    if ([self messagesURL:self.messages.URL mainFrame:YES]) {
        [self.messages callAsyncJavaScript:@"window.renderConversationDirectory?.(entries,'account',hosts,false)"
            arguments:@{@"entries":entries, @"hosts":hosts} inFrame:nil inContentWorld:self.navigationWorld completionHandler:nil];
    }
    if ([self personalURL:self.personal.URL]) {
        [self.personal callAsyncJavaScript:@"window.renderConversationDirectory?.(entries,'private',hosts,signedOut,subject)"
                                 arguments:@{@"entries":entries, @"hosts":hosts, @"signedOut":@(self.needsSignIn || !self.directory.accountSubject),
                                             @"subject":self.directory.accountSubject ?: @""}
                                   inFrame:nil inContentWorld:WKContentWorld.pageWorld completionHandler:nil];
    }
    if (self.documentReady && self.activeKey && [self.directory route:self.web.URL]) {
        [self.web callAsyncJavaScript:@"window.renderConversationDirectory?.(entries, active, hosts, signedOut)"
                            arguments:@{
                                @"entries" : entries,
                                @"active" : self.activeKey,
                                @"signedOut" : @(self.needsSignIn), @"hosts":hosts
                            }
                              inFrame:nil
                       inContentWorld:self.navigationWorld
                    completionHandler:nil];
    }
}
- (void)recordChat {
    NSURL *url = self.web.URL;
    if (self.content.subviews.lastObject != self.web || self.openingKey || !self.activeKey || !self.documentReady || self.restoreTask)
        return;
    NSString *space = parameter(url, @"space");
    if (space && ![[self.directory keyAt:url space:space] isEqual:self.activeKey])
        return;
    if (![[self.directory route:url] isEqual:[self.directory route:[NSURL URLWithString:self.activeKey]]])
        return;
    if ([fragmentOf(url) isEqual:@"new-chat"]) {
        [self.directory visitDraft:self.activeKey];
        return;
    }
    if (url.fragment.length && !directPeer(url)) return;
    NSString *peer = directPeer(url);
    [self.directory visit:self.activeKey
                     task:parameter(url, @"task")
                     peer:peer && [self.members containsObject:peer] ? peer : nil];
}
- (void)observeValueForKeyPath:(NSString *)path
                      ofObject:(id)object
                        change:(NSDictionary *)change
                       context:(void *)context {
    if (object == self.web && [path isEqual:@"URL"])
        [self recordChat];
    else
        [super observeValueForKeyPath:path ofObject:object change:change context:context];
}
- (void)createWorkspace {
    NSString *name = self.createName;
    self.createName = nil; // An interrupted response must never replay the user's POST.
    NSUInteger revision = self.documentRevision;
    NSURL *route = [self.directory route:self.web.URL];
    if (!self.web.device || ![route isEqual:[self.directory route:[self.directory workspaceURL:self.host[@"workspace"]]]])
        return;
    [self.web
        callAsyncJavaScript:self.workspaceScript
                  arguments:@{
                      @"createName" : name,
                      @"restoreTask" : @"",
                      @"expectedSubject" : self.web.subject ?: @"",
                      @"checkAccount" : @YES
                  }
                    inFrame:nil
             inContentWorld:WKContentWorld.pageWorld
          completionHandler:^(id result, NSError *error) {
              if (revision != self.documentRevision || self.onHome || self.inMessages)
                  return;
              NSString *key = [result isKindOfClass:NSDictionary.class]
                                  ? [self.directory keyAt:route space:result[@"created"]]
                                  : nil;
              if (key) {
                  NSURLComponents *target = [NSURLComponents componentsWithString:key];
                  target.fragment = @"new-chat";
                  [self openWeb:[self.directory deviceDestination:target.URL]];
                  return;
              }
              [self showHome:nil];
              [self
                  showError:error.userInfo[@"WKJavaScriptExceptionMessage"]
                                ?: @"Could not confirm creation. Check your folders before trying again."];
          }];
}
- (void)showError:(NSString *)message {
    [self.home callAsyncJavaScript:@"window.showError(message)"
                         arguments:@{@"message" : message}
                           inFrame:nil
                    inContentWorld:WKContentWorld.pageWorld
                 completionHandler:nil];
}
- (void)readDirectory {
    if (!self.accountProfile || (self.inMessages && !self.openingKey)) return;
    NSURL *route = [self.directory route:self.web.URL];
    if (!route || !self.documentReady || self.readingDirectory || self.synced || (self.web.workspaceKey && !self.web.shellReady))
        return;
    self.readingDirectory = YES;
    NSUInteger revision = self.documentRevision;
    BOOL readyAtStart = self.web.shellReady;
    BOOL reusing = self.web.workspaceKey != nil;
    NSString *restore = self.restoreTask;
    [self.web
        callAsyncJavaScript:self.workspaceScript
                  arguments:@{
                      @"createName" : @"",
                      @"restoreTask" : restore ?: @"",
                      // Check a fresh navigation before waiting for its workspace worker.
                      @"expectedSubject" : self.web.subject ?: self.accountSubject ?: @"",
                      @"checkAccount" : @(!self.checkedAccount)
                  }
                    inFrame:nil
             inContentWorld:WKContentWorld.pageWorld
          completionHandler:^(id result, NSError *error) {
              if (revision != self.documentRevision)
                  return;
              self.readingDirectory = NO;
              if (self.inMessages && !self.openingKey) return;
              // A background page cannot change the account selected by Home.
              if (self.onHome && !self.openingKey && !self.web.device &&
                  (![result isKindOfClass:NSDictionary.class] || ![self.directory.accountSubject isEqual:result[@"subject"]])) {
                  self.synced = YES;
                  return;
              }
              if (![result isKindOfClass:NSDictionary.class]) {
                  self.synced = YES;
                  if (self.openingKey && self.web.workspaceKey) {
                      // A suspended page may have lost its host session. Reconnect once.
                      NSURL *target = self.openingDestination ?: [self.directory entryURL:self.openingKey];
                      self.web.workspaceKey = self.web.subject = nil;
                      if (target)
                          [self loadWorkspaceTarget:target];
                  } else if (self.createName || self.openingKey) {
                      [self showHome:nil];
                      [self
                          showError:
                              error.userInfo[@"WKJavaScriptExceptionMessage"]
                                  ?: @"Could not connect to this Mac’s host. Reconnect and try again."];
                  }
                  return;
              }
              // A foreground router check supersedes any outstanding Home request.
              if (!self.web.device) {
                  NSString *subject = result[@"changedAccount"] ?: result[@"subject"];
                  if (subject && ![self acceptRouterSubject:subject]) return;
                  if (!self.onHome || self.openingKey) ++self.accountCheck;
              }
              if ([result[@"signedOut"] boolValue] || result[@"changedAccount"]) {
                  self.synced = YES;
                  self.needsSignIn = [result[@"signedOut"] boolValue];
                  self.activeKey = nil;
                  self.web.workspaceKey = self.web.subject = nil;
                  [self.recentViews removeAllObjects];
                  [self.directory signOut];
                  if (result[@"changedAccount"])
                      [self.directory useAccount:result[@"changedAccount"]];
                  if (self.openingKey || result[@"changedAccount"])
                      [self showHome:nil];
                  [self drawDirectory];
                  return;
              }
              if ([result[@"waiting"] boolValue]) {
                  self.checkedAccount = YES;
                  if (result[@"subject"]) {
                      self.needsSignIn = NO;
                      [self.directory useAccount:result[@"subject"]];
                      [self drawDirectory];
                  }
                  if (!readyAtStart && self.web.shellReady)
                      [self readDirectory];
                  return;
              }
              if (![self.directory reconcile:result at:self.web.URL]) {
                  if (self.openingKey) {
                      [self showHome:nil];
                      [self showError:@"Couldn’t verify this host. Reconnect to try again."];
                  }
                  return;
              }
              if (!self.web.device) self.needsSignIn = NO;
              self.synced = YES;
              self.activeKey = [self.directory keyAt:route space:result[@"space"]];
              self.web.workspaceKey = [result[@"missing"] boolValue] ? nil : self.activeKey;
              self.web.subject = result[@"subject"];
              self.web.shellReady = self.web.shellReady || [result[@"ready"] boolValue];
              [self pruneRecentViews];
              self.members = result[@"members"];
              self.restoreTask = nil;
              NSString *peer = self.restorePeer;
              self.restorePeer = nil;
              if ((self.explicitConversation && result[@"fallback"]) ||
                  ((self.openingKey || self.explicitConversation) && peer && ![self.members containsObject:peer])) {
                  self.web.workspaceKey = nil;
                  [self showHome:nil];
                  [self showError:@"That conversation is no longer available in this host."];
                  return;
              }
              self.explicitConversation = NO;
              if (self.openingKey && ([result[@"missing"] boolValue] || ![self.openingKey isEqual:self.activeKey])) {
                  self.web.workspaceKey = nil;
                  [self showHome:nil];
                  [self showError:@"You no longer have access to this host."];
                  return;
              }
              if (self.createName && !self.onHome) {
                  [self createWorkspace];
                  return;
              }
              if (!self.onHome && [result[@"missing"] boolValue]) {
                  if (self.activeKey)
                      [self openWeb:[self.directory entryURL:self.activeKey]];
                  else {
                      [self showHome:nil];
                      [self showError:@"This host is no longer available to your account."];
                  }
                  return;
              }
              if ((!self.onHome || self.openingKey) && self.activeKey && result[@"fallback"]) {
                  [self.directory visit:self.activeKey
                                   task:result[@"fallback"]
                                   peer:peer && [self.members containsObject:peer] ? peer : nil];
                  NSURL *url = [self.directory entryURL:self.activeKey];
                  if (self.openingKey) {
                      self.web.workspaceKey = nil;
                      [self loadWorkspaceTarget:url];
                  } else
                      [self openWeb:url];
                  return;
              }
              if (!reusing && (!self.onHome || self.openingKey) && peer && [self.members containsObject:peer] && !self.web.URL.fragment.length)
                  [self.web callAsyncJavaScript:@"location.hash = 'dm/' + encodeURIComponent(peer)"
                                      arguments:@{@"peer" : peer}
                                        inFrame:nil
                                 inContentWorld:WKContentWorld.pageWorld
                              completionHandler:nil];
              [self drawDirectory];
              if (reusing && self.openingKey && self.openingDestination &&
                  (restore || peer || [fragmentOf(self.openingDestination) isEqual:@"new-chat"]) &&
                  (![fragmentOf(self.web.URL) isEqual:fragmentOf(self.openingDestination)] ||
                   (restore && ![restore isEqual:parameter(self.web.URL,@"task")]))) {
                  [self selectVerifiedDestination:self.openingDestination];
                  return;
              }
              if (self.openingKey)
                  [self revealWorkspace];
              else if (!self.onHome && self.activeKey) {
                  [self recordChat];
                  self.bar.hidden = YES;
              }
          }];
}
// Reuse the authenticated page only after checking the account, membership and
// requested chat. A suspended page may not have the new row in its DOM yet.
- (void)selectVerifiedDestination:(NSURL *)destination {
    NSString *task = parameter(destination, @"task");
    NSString *peer = directPeer(destination);
    NSUInteger revision = self.documentRevision;
    [self.web callAsyncJavaScript:
        @"if (peer) {"
         "  [...document.querySelectorAll('#contacts [data-peer]')].find(r => r.dataset.peer === peer)?.click();"
         "  return location.hash === '#dm/' + encodeURIComponent(peer);"
         "}"
         "if (!task) document.getElementById('new-chat')?.click();"
         "else {"
         "  const row = () => [...document.querySelectorAll('#chats [data-id]')].find(r => r.dataset.id === task);"
         "  if (!row()) await window.refreshHostChats?.();"
         "  row()?.querySelector('.chat-item')?.click();"
         "}"
         "const url = new URL(location.href);"
         "return task ? !url.hash && url.searchParams.get('task') === task : url.hash === '#new-chat' && !url.searchParams.has('task');"
                    arguments:@{@"task":task ?: @"", @"peer":peer ?: @""} inFrame:nil inContentWorld:WKContentWorld.pageWorld
            completionHandler:^(id selected, NSError *error) {
                if (revision != self.documentRevision || self.openingDestination != destination) return;
                if ([selected boolValue]) {
                    [self revealWorkspace];
                    return;
                }
                self.restoreTask = task;
                self.restorePeer = peer;
                self.explicitConversation = task != nil || peer != nil;
                self.web.workspaceKey = nil;
                [self loadWorkspaceTarget:destination];
            }];
}
- (void)switchWorkspace:(NSString *)key {
    [self switchWorkspace:key destination:nil];
}
- (void)switchWorkspace:(NSString *)key destination:(NSURL *)destination {
    [self recordChat];
    NSURL *url = destination ?: [self.directory entryURL:key];
    if (!url)
        return;
    self.createName = nil;
    if (!destination && !self.openingKey && self.web.superview && [self.activeKey isEqual:key] &&
        (!self.web.URL.fragment.length || directPeer(self.web.URL)))
        return;
    self.explicitConversation = destination && (parameter(url,@"task") || [url.fragment hasPrefix:@"dm/"]);
    self.waitingForHost = NO;
    self.localDestination = nil;
    self.restoreTask = parameter(url, @"task");
    self.restorePeer = directPeer(url);
    [self markOpening:key];
    self.openingDestination = destination ?: (self.restoreTask || self.restorePeer ? url : nil);
    NSArray *pages = [(self.recentViews ?: @[]) arrayByAddingObject:self.web];
    BOOL connectedHost = NO;
    for (WorkspaceWebView *view in pages.reverseObjectEnumerator) {
        // If the click races preparation, adopt that navigation and let its
        // normal completion verify the destination instead of reconnecting.
        if (view.preparation && [view.workspaceKey isEqual:key] && [view.subject isEqual:self.directory.accountSubject] &&
            [self.directory entryURL:key] && (self.restoreTask || self.restorePeer || [fragmentOf(url) isEqual:@"new-chat"])) {
            [self useWorkspaceView:view];
            [self watchSwitch:url cached:YES];
            [self readDirectory];
            return;
        }
        if (view.device != [self.directory isDeviceURL:url] || !view.workspaceKey || !view.shellReady || view.loading ||
            (!view.device && ![view.subject isEqual:self.directory.accountSubject]) ||
            ![[self.directory route:view.URL] isEqual:[self.directory route:url]])
            continue;
        connectedHost = YES;
        NSString *space = parameter(view.URL, @"space");
        BOOL exact = (!self.restoreTask || [self.restoreTask isEqual:parameter(view.URL, @"task")]) &&
                     [fragmentOf(view.URL) isEqual:fragmentOf(url)];
        BOOL canSelect = self.restoreTask || self.restorePeer || (destination && [fragmentOf(url) isEqual:@"new-chat"]);
        if ([view.workspaceKey isEqual:key] && (!space || [[self.directory keyAt:view.URL space:space] isEqual:key]) &&
            (exact || canSelect)) {
            [self useWorkspaceView:view];
            if (!view.device) [self watchSwitch:url cached:YES];
            if (!destination && !self.restoreTask && !self.restorePeer)
                self.restoreTask = parameter(view.URL, @"task");
            [self readDirectory];
            return;
        }
    }
    if (([self.directory isDeviceKey:key] && ![self.directory isDeviceURL:url]) ||
        ([[self.directory route:url] isEqual:[self.directory route:[self.directory workspaceURL:self.host[@"workspace"]]]] &&
        ([self.host[@"stage"] isEqual:@"stopped"] || (!connectedHost && [self.host[@"stage"] isEqual:@"existing"])))) {
        self.localDestination = url;
        [self prepareLocalHost];
    } else
        [self loadWorkspaceTarget:url];
}
- (void)prepareLocalHost {
    if (!self.openingKey) {
        [self display:self.home];
        [self.home evaluateJavaScript:@"window.showPage('host')" completionHandler:nil];
    }
    if (self.host[@"local"]) {
        NSURL *url = [self.directory deviceDestination:self.localDestination];
        self.localDestination = nil;
        [self openWeb:url];
    } else
        [self command:@"start"];
}
- (void)command:(NSString *)action {
    BOOL poll = [action isEqual:@"status"];
    if (self.busy || (poll && self.checking))
        return;
    if (![self canUseHost:NO]) {
        [self publish:nil];
        return;
    }
    NSString *profile = self.accountProfile;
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
      task.environment = [self controllerEnvironment];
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
        if ([profile isEqual:self.accountProfile]) [self publish:result];
      });
    });
}
- (void)refresh {
    if (!self.accountProfile) return;
    if (self.home && !self.busy)
        [self command:@"status"];
}
- (BOOL)inMessages {
    return self.messages.superview || self.messagesStatus.superview;
}
- (void)returnToChats:(id)sender {
    // Hosted pages, including a warm draft, must pass the usual access check.
    if (!self.returnToPersonal && self.web.shellReady && self.activeKey &&
        [self.activeKey isEqual:self.web.workspaceKey] && [self.directory entryURL:self.activeKey])
        [self switchWorkspace:self.activeKey destination:self.web.URL];
    else [self showPersonal:nil];
}
- (void)closeMessages {
    NSString *notice = self.messages ? [self.noticeIDs objectForKey:self.messages] : nil;
    if (notice) {
        [self.notifications removePendingNotificationRequestsWithIdentifiers:@[notice]];
        [self.notifications removeDeliveredNotificationsWithIdentifiers:@[notice]];
        [self.noticeIDs removeObjectForKey:self.messages];
    }
    [self.messages.configuration.userContentController removeScriptMessageHandlerForName:@"messageNotification"
        contentWorld:self.navigationWorld];
    self.messages.navigationDelegate = nil;
    self.messages.UIDelegate = nil;
    [self.messages.configuration.userContentController removeScriptMessageHandlerForName:@"accountNavigation"
        contentWorld:self.navigationWorld];
    [self.messages.configuration.userContentController removeScriptMessageHandlerForName:@"commandLine"
        contentWorld:self.navigationWorld];
    [self.messages stopLoading];
    // End the sign-in, retaining the approved device and sealed outbox.
    [self.messages.configuration.websiteDataStore removeDataOfTypes:[NSSet setWithObject:WKWebsiteDataTypeCookies]
        modifiedSince:NSDate.distantPast completionHandler:^{}];
    self.messages = nil;
    self.messagesConnection = nil;
    self.accountCatalog = nil;
}
- (NSView *)messagesStatus:(NSString *)failure {
    NSView *page = [NSView new];
    NSTextField *note = [NSTextField wrappingLabelWithString:failure ?: @"Opening conversation…"];
    note.alignment = NSTextAlignmentCenter;
    NSButton *back = [NSButton buttonWithTitle:@"Cancel" target:self action:@selector(returnToChats:)];
    NSStackView *stack = [NSStackView stackViewWithViews:@[note, back]];
    if (failure) [stack insertArrangedSubview:[NSButton buttonWithTitle:@"Try Again" target:self
        action:@selector(retryMessages:)] atIndex:1];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.spacing = 14;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [page addSubview:stack];
    [NSLayoutConstraint activateConstraints:@[
        [stack.centerXAnchor constraintEqualToAnchor:page.centerXAnchor],
        [stack.centerYAnchor constraintEqualToAnchor:page.centerYAnchor],
        [note.widthAnchor constraintEqualToConstant:400]
    ]];
    self.messagesStatus = page;
    [self display:page];
    return page;
}
- (WKWebsiteDataStore *)messagesStore {
    // The profile is the helper's SHA-256 of origin and account identity.
    // macOS 13 has one persistent store. Reserve it for Messages alone. The
    // client also scopes device keys and queued envelopes by verified subject.
    if (@available(macOS 14.0, *)) {
        NSMutableString *uuid = [[self.accountProfile substringToIndex:32] mutableCopy];
        for (NSNumber *offset in @[@8, @13, @18, @23]) [uuid insertString:@"-" atIndex:offset.unsignedIntegerValue];
        return [WKWebsiteDataStore dataStoreForIdentifier:[[NSUUID alloc] initWithUUIDString:uuid]];
    }
    return WKWebsiteDataStore.defaultDataStore;
}
- (void)retryMessages:(id)sender { [self openMessages:self.messagesTarget]; }
- (void)openMessages:(NSString *)room {
    if (!self.accountSubject.length || self.accountProfile.length != 64) return;
    if ([room isEqual:@""]) room = nil;
    if (room && (![room isKindOfClass:NSString.class] || ![[NSUUID alloc] initWithUUIDString:room])) return;
    NSString *target = room ?: @"new";
    self.messagesTarget = room;
    if (self.messages.superview) {
        [self selectRoom:target];
        return;
    }
    // A previous load must not reveal its page while this opening is verifying access.
    if (self.messages && (!self.accountCatalog || self.messages.loading)) [self closeMessages];
    if (!self.onHome && !self.inMessages) self.returnToPersonal = self.personal.superview != nil;
    [self recordChat];
    [self markOpening:nil];
    self.waitingForHost = self.explicitConversation = NO;
    self.createName = self.restoreTask = self.restorePeer = nil;
    self.localDestination = nil;
    NSView *page = [self messagesStatus:nil];
    // Verify the exact cookie being transferred, before showing even a cached
    // conversation. Never trust a previous login in a persistent WebKit store.
    [self fetchRouterAccount:@[] reply:^(NSDictionary *body, NSInteger status, NSHTTPCookie *login) {
        if (!page.superview) return;
        if ((status == 401 || status == 200) && ![self acceptRouterSubject:status == 401 ? nil : body[@"subject"]]) return;
        if (status != 200) {
            [self messagesStatus:@"Couldn’t verify your OpenSci session. Check your connection and try again."];
            return;
        }
        [self loadMessages:target account:body login:login];
    }];
}
- (void)selectRoom:(NSString *)target {
    [self.messages callAsyncJavaScript:@"if(target!=='new') document.getElementById('chats')?.removeAttribute('data-find-people');"
                                       "location.hash = target" arguments:@{@"target":target}
        inFrame:nil inContentWorld:self.navigationWorld completionHandler:nil];
}
- (void)loadMessages:(NSString *)target account:(NSDictionary *)body login:(NSHTTPCookie *)login {
    NSURL *url = [NSURL URLWithString:[self.origin stringByAppendingFormat:@"/connect/messages#%@", target]];
    NSString *connection = body[@"connection"];
    if (self.accountProfile.length != 64 || ![self messagesURL:url mainFrame:YES] ||
        ![connection isKindOfClass:NSString.class] || !connection.length || ![body[@"messaging"] isEqual:@YES] ||
        !login.HTTPOnly || !login.secure || ![login.path isEqual:@"/"]) {
        if (self.inMessages) [self messagesStatus:@"Couldn’t open this conversation on OpenSci. Check your sign-in and try again."];
        return;
    }
    if ([self.messagesConnection isEqual:connection] && [self messagesURL:self.messages.URL mainFrame:YES]) {
        [self selectRoom:target];
        [self display:self.messages];
        return;
    }
    [self closeMessages];
    WKWebViewConfiguration *config = [WKWebViewConfiguration new];
    config.applicationNameForUserAgent = @"BelltowerDesktop/Messages";
    config.websiteDataStore = [self messagesStore];
    // Only our bundled, isolated directory can navigate. No native handlers
    // exist in the page world. Never load a host document in this store.
    [self addDesktopScripts:config];
    [config.userContentController addScriptMessageHandler:self contentWorld:self.navigationWorld name:@"accountNavigation"];
    NSString *script = [[self resourceText:@"chat-directory.mjs"] stringByAppendingString:
        @"\n(() => {"
        "const chats = document.getElementById('chats'); if (!chats) return;"
        "const send = body => webkit.messageHandlers.accountNavigation.postMessage(body);"
        "window.renderConversationDirectory = window.mountDesktopDirectory(send,true);"
        "const publish = () => {"
        "  const items = JSON.parse(chats.dataset.accountCatalog || 'null');"
        "  send({action:'accountCatalog',items});"
        "};"
        "new MutationObserver(publish).observe(chats,{attributes:true,attributeFilter:['data-account-catalog']});"
        "if (chats.hasAttribute('data-account-catalog')) publish();"
        "document.addEventListener('click', e => {"
        "  if (!e.isTrusted) return;"
        "  if (e.target.closest?.('#new-chat,#toolbar-new-chat')) send({action:'home'});"
        "  const node = e.target.closest?.('#agent-tree button[data-id],button[data-task-source]');"
        "  if (node) {"
        "    const {pin,space} = node.hasAttribute('data-task-source') ? node.dataset : document.getElementById('agent-tree').dataset;"
        "    send({action:'openTask',pin,space,id:node.dataset.id});"
        "  }"
        "},true);"
        "})();"];
    [config.userContentController addUserScript:[[WKUserScript alloc] initWithSource:script
        injectionTime:WKUserScriptInjectionTimeAtDocumentEnd forMainFrameOnly:YES inContentWorld:self.navigationWorld]];
    WKWebView *view = [[WKWebView alloc] initWithFrame:self.content.bounds configuration:config];
    view.navigationDelegate = self;
    view.UIDelegate = self;
    self.messages = view;
    self.messagesConnection = connection;
    // Persist only the messaging device. Recreate the router's two cookies
    // as session cookies. The public view generation never authorizes a request.
    NSString *route = [NSString stringWithFormat:@"__Host-opensci-route=%@; Secure; HttpOnly; Path=/; SameSite=Lax", login.value];
    NSString *generation = [NSString stringWithFormat:@"__Host-opensci-view=%@; Secure; Path=/; SameSite=Lax", connection];
    dispatch_group_t ready = dispatch_group_create();
    for (NSString *header in @[route, generation]) {
        NSHTTPCookie *cookie = [NSHTTPCookie cookiesWithResponseHeaderFields:@{@"Set-Cookie":header} forURL:url].firstObject;
        if (!cookie) { [self messagesFailed]; return; }
        dispatch_group_enter(ready);
        [config.websiteDataStore.httpCookieStore setCookie:cookie completionHandler:^{ dispatch_group_leave(ready); }];
    }
    dispatch_group_notify(ready, dispatch_get_main_queue(), ^{
        if (self.messages == view)
            [view loadRequest:[NSURLRequest requestWithURL:url cachePolicy:NSURLRequestReloadIgnoringLocalCacheData timeoutInterval:20]];
    });
}
- (BOOL)messagesURL:(NSURL *)url mainFrame:(BOOL)mainFrame {
    NSURL *origin = [NSURL URLWithString:self.origin];
    if (![url.scheme isEqual:@"https"] || url.user || url.password ||
        ![url.host.lowercaseString isEqual:origin.host.lowercaseString] ||
        ![(url.port ?: @443) isEqual:(origin.port ?: @443)]) return NO;
    NSString *path = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO].percentEncodedPath;
    return mainFrame && [path isEqual:@"/connect/messages"] && !url.query;
}
- (void)updateAccountCatalog:(id)items {
    // Only navigation metadata may cross into other views. No envelopes,
    // text previews, account IDs, device details or arbitrary page fields.
    NSMutableArray *catalog = [NSMutableArray new];
    for (id row in [items isKindOfClass:NSArray.class] ? items : @[]) {
        if (![row isKindOfClass:NSDictionary.class] || ![row[@"id"] isKindOfClass:NSString.class] ||
            ![[NSUUID alloc] initWithUUIDString:row[@"id"]] || ![row[@"title"] isKindOfClass:NSString.class]) continue;
        NSMutableDictionary *item = [@{@"id":row[@"id"], @"title":row[@"title"]} mutableCopy];
        for (NSString *field in @[@"updated",@"unread",@"self",@"humanCount",@"agentCount"])
            if ([row[field] isKindOfClass:NSNumber.class]) item[field] = row[field];
        [catalog addObject:item];
    }
    self.accountCatalog = [items isKindOfClass:NSArray.class] ? catalog : nil;
    [self drawDirectory];
}
- (void)directoryAction:(NSDictionary *)body {
    if (!self.accountProfile) return;
    NSString *action = body[@"action"], *key = body[@"value"];
    if ([action isEqual:@"signin"]) [self signInFromDirectory];
    else if ([action isEqual:@"messages"]) [self openMessages:body[@"id"]];
    else if ([action isEqual:@"signout"]) [self signOut];
    else if ([action isEqual:@"checkAccount"] && self.web.device) [self checkJoinedAccount];
    else if ([action isEqual:@"home"]) [self startChatHome:nil];
    else if ([action isEqual:@"directory"]) [self showWorkspaces:nil];
    else if ([action isEqual:@"hosting"]) [self showHosting:nil];
    else if ([action isEqual:@"archive"]) [self archiveEntry:key mode:body[@"mode"]];
    else if ([action isEqual:@"ownedHost"]) [self openOwnedHost:key];
    else if ([action isEqual:@"newPage"] || [action isEqual:@"joinPage"])
        [self showHomePage:[action isEqual:@"newPage"] ? @"new" : @"join" automatic:NO];
    else if ([action isEqual:@"conversation"] || [action isEqual:@"switch"]) {
        NSString *kind = body[@"kind"];
        if ([key isEqual:@"private"]) {
            if ([kind isEqual:@"chat"]) {
                if (![[self.privateCatalog valueForKey:@"id"] containsObject:body[@"id"]]) return;
                [self showPersonal:nil];
                [self.personal callAsyncJavaScript:@"[...document.querySelectorAll('#chats [data-id]')].find(row=>row.dataset.id===id)?.querySelector('.chat-item')?.click()"
                          arguments:@{@"id":body[@"id"]} inFrame:nil inContentWorld:WKContentWorld.pageWorld completionHandler:nil];
            } else [self showPersonal:[kind isEqual:@"new"] ? self : nil];
        } else if ([action isEqual:@"switch"]) [self switchWorkspace:key];
        else {
            NSURL *url = [self.directory destination:key kind:kind identifier:body[@"id"]];
            if (url) [self switchWorkspace:key destination:url];
        }
    }
}
- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)m {
    if ([m.name isEqual:@"messageNotification"]) {
        [self messageNotification:m];
        return;
    }
    if ([m.name isEqual:@"accountNavigation"]) {
        if (m.webView != self.messages || ![m.world isEqual:self.navigationWorld] || !m.frameInfo.mainFrame ||
            ![self messagesURL:m.frameInfo.request.URL mainFrame:YES] || ![self messagesURL:self.messages.URL mainFrame:YES] ||
            ![m.body isKindOfClass:NSDictionary.class]) return;
        NSString *action = m.body[@"action"];
        if ([action isEqual:@"accountCatalog"]) [self updateAccountCatalog:m.body[@"items"]];
        else if (self.messages.superview && [action isEqual:@"openTask"]) {
            // Only a graph or source click in our isolated world may open this fixed
            // destination. Host content belongs in the usual host WebView.
            NSString *pin = m.body[@"pin"], *space = m.body[@"space"], *task = m.body[@"id"];
            if (![pin isKindOfClass:NSString.class] || pin.length != 64 ||
                ![space isKindOfClass:NSString.class] || ![[NSUUID alloc] initWithUUIDString:space] ||
                ![task isKindOfClass:NSString.class] || ![[NSUUID alloc] initWithUUIDString:task] ||
                ![self.ownedHostSubject isEqual:self.directory.accountSubject]) return;
            NSString *route = [NSString stringWithFormat:@"%@/connect/%@/workspace", self.origin, pin];
            if (![[self.ownedHosts valueForKey:@"route"] containsObject:route]) {
                [self showError:@"This task’s host is unavailable. Check your hosts and try again."];
                return;
            }
            NSURL *url = [self.directory workspaceURL:[NSString stringWithFormat:@"%@?space=%@&task=%@",route,space,task]];
            NSString *key = [self.directory keyAt:url space:space];
            if (key && url) [self switchWorkspace:key destination:url];
        }
        else if (self.messages.superview &&
                 [@[@"messages", @"conversation", @"switch", @"home", @"directory", @"ownedHost",
                    @"hosting", @"joinPage", @"newPage", @"archive", @"signin", @"signout"] containsObject:action])
            [self directoryAction:m.body];
        return;
    }
    if ([m.webView isKindOfClass:WorkspaceWebView.class] && [m.name isEqual:@"workspaceNavigation"] &&
        [m.world isEqual:self.navigationWorld] && m.frameInfo.mainFrame &&
        [[self.directory route:m.frameInfo.request.URL] isEqual:[self.directory route:m.webView.URL]] &&
        [m.body isKindOfClass:NSDictionary.class]) {
        NSString *action = m.body[@"action"];
        WorkspaceWebView *source = (WorkspaceWebView *)m.webView;
        if (source.preparation) {
            if ([action isEqual:@"attention"]) [self.recentViews removeObject:source];
            if ([action isEqual:@"ready"] && [self.recentViews containsObject:source] &&
                [[self.directory route:source.URL] isEqual:[self.directory route:[NSURL URLWithString:source.workspaceKey]]])
                source.shellReady = YES;
            return;
        }
        if ([action isEqual:@"ready"] && m.webView == self.web) {
            self.web.shellReady = YES;
            // A fast local host can return its directory before WebKit installs navigation.
            if (self.synced)
                [self drawDirectory];
            else
                [self readDirectory];
            [self revealWorkspace];
        } else if ([action isEqual:@"attention"] && m.webView == self.web && self.openingKey &&
                   (!self.web.workspaceKey || [self.web.workspaceKey isEqual:self.openingKey])) {
            // The routed page needs input (sign-in, invitation, or a reconnect).
            [self markOpening:nil];
            [self display:self.web];
        } else if ([action isEqual:@"catalog"]) {
            if ([self verifiedWorkspaceView:source] &&
                [self.directory updateCatalog:m.body[@"items"] space:m.body[@"space"] at:source.URL])
                [self drawDirectory];
        } else if ([action isEqual:@"recent"]) {
            if (!self.onHome && m.webView == self.web && [self.web.workspaceKey isEqual:self.activeKey] &&
                [self.activeKey isEqual:m.body[@"value"]])
                [self.directory rememberRecent:m.body[@"items"] workspace:self.activeKey];
        } else if (m.webView != self.content.subviews.lastObject)
            return;
        else [self directoryAction:m.body];
        return;
    }
    if (m.webView != self.home || !m.frameInfo.mainFrame ||
        ![m.frameInfo.request.URL.path isEqual:self.homeFile.path] ||
        ![m.body isKindOfClass:NSDictionary.class])
        return;
    NSString *action = m.body[@"action"], *value = m.body[@"value"];
    if (![action isKindOfClass:NSString.class] || ![value isKindOfClass:NSString.class])
        return;
    if ([action isEqual:@"ready"]) {
        [self drawDirectory];
        if (self.onHome) [self refresh];
        return;
    }
    if (!self.onHome) return;
    if ([action isEqual:@"stay"]) {
        [self markOpening:nil];
        self.waitingForHost = NO;
        self.localDestination = nil;
        self.restoreTask = self.restorePeer = nil;
        self.explicitConversation = NO;
        return;
    }
    if ([action isEqual:@"join"]) {
        [self join:value];
        return;
    }
    if ([action isEqual:@"home"]) {
        [self returnToChats:nil];
        return;
    }
    if ([action isEqual:@"switch"]) {
        [self switchWorkspace:value];
        return;
    }
    if ([action isEqual:@"compose"]) {
        NSURL *url = [self.directory destination:value kind:@"new" identifier:nil];
        if (url) [self switchWorkspace:value destination:url];
        return;
    }
    if ([action isEqual:@"signin"]) { [self signInFromDirectory]; return; }
    if ([action isEqual:@"ownedHost"]) { [self openOwnedHost:value]; return; }
    if ([action isEqual:@"create"]) {
        NSString *name = [value stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (!name.length || name.length > 80 || self.createName)
            return;
        self.createName = name;
        self.restoreTask = nil;
        self.restorePeer = nil;
        self.localDestination = nil;
        [self prepareLocalHost];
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
            @"Collaborators will disconnect. The files and chat history stay on this Mac.";
        [a addButtonWithTitle:@"Keep hosting"];
        [a addButtonWithTitle:@"Stop hosting"];
        if ([a runModal] == NSAlertSecondButtonReturn) {
            self.waitingForHost = NO;
            [self command:@"stop"];
        }
        return;
    }
    if ([action isEqual:@"log"] && [self canUseHost:NO]) {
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
    if ([action isEqual:@"open"])
        [self openWeb:[self.directory deviceDestination:nil] ?: [self.directory workspaceURL:self.host[@"workspace"]]];
}
- (void)webView:(WKWebView *)view didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge
      completionHandler:(void (^)(NSURLSessionAuthChallengeDisposition, NSURLCredential *))finish {
    NSURLProtectionSpace *peer = challenge.protectionSpace;
    NSURL *device = self.host[@"local"] ? [NSURL URLWithString:self.host[@"local"]] : nil;
    if (![view isKindOfClass:WorkspaceWebView.class] || !((WorkspaceWebView *)view).device ||
        ![peer.authenticationMethod isEqual:NSURLAuthenticationMethodServerTrust] ||
        ![peer.host isEqual:device.host] || peer.port != device.port.integerValue) {
        finish(NSURLSessionAuthChallengePerformDefaultHandling, nil); return;
    }
    NSString *pem = [NSString stringWithContentsOfURL:[self.state URLByAppendingPathComponent:@"identity/host.pem"]
                                             encoding:NSASCIIStringEncoding error:NULL];
    pem = [[pem stringByReplacingOccurrencesOfString:@"-----BEGIN CERTIFICATE-----" withString:@""]
                stringByReplacingOccurrencesOfString:@"-----END CERTIFICATE-----" withString:@""];
    NSData *expected = pem ? [[NSData alloc] initWithBase64EncodedString:pem options:NSDataBase64DecodingIgnoreUnknownCharacters] : nil;
    SecTrustRef trust = peer.serverTrust;
    NSArray *chain = trust ? CFBridgingRelease(SecTrustCopyCertificateChain(trust)) : nil;
    SecCertificateRef leaf = (__bridge SecCertificateRef)chain.firstObject;
    NSData *actual = leaf ? CFBridgingRelease(SecCertificateCopyData(leaf)) : nil;
    BOOL valid = [expected isEqual:actual];
    if (valid) {
        SecPolicyRef policy = SecPolicyCreateSSL(true, CFSTR("workspace.invalid"));
        valid = SecTrustSetPolicies(trust, policy) == errSecSuccess &&
                SecTrustSetAnchorCertificates(trust, (__bridge CFArrayRef)@[chain.firstObject]) == errSecSuccess &&
                SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess && SecTrustEvaluateWithError(trust, NULL);
        CFRelease(policy);
    }
    finish(valid ? NSURLSessionAuthChallengeUseCredential : NSURLSessionAuthChallengeCancelAuthenticationChallenge,
           valid ? [NSURLCredential credentialForTrust:trust] : nil);
}
- (void)webView:(WKWebView *)v
    decidePolicyForNavigationAction:(WKNavigationAction *)action
                    decisionHandler:(void (^)(WKNavigationActionPolicy))answer {
    NSURL *u = action.request.URL;
    if (v == self.messages) {
        BOOL main = action.targetFrame.mainFrame;
        NSString *blob = [NSString stringWithFormat:@"blob:%@/", self.origin];
        if (action.shouldPerformDownload && action.sourceFrame.mainFrame && v.superview &&
            [self messagesURL:v.URL mainFrame:YES] && [u.absoluteString hasPrefix:blob]) {
            answer(WKNavigationActionPolicyDownload);
            return;
        }
        BOOL allow = action.targetFrame && !action.shouldPerformDownload && [action.request.HTTPMethod isEqual:@"GET"] &&
            [self messagesURL:u mainFrame:main];
        answer(allow ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
        if (!allow && main && self.messagesStatus.superview) {
            [self messagesFailed];
        } else if (!allow && main && action.sourceFrame.mainFrame && v.superview && [self messagesURL:v.URL mainFrame:YES]) {
            NSString *base = self.origin;
            // A fatal page error may have removed the entire chat shell.
            if (!self.accountCatalog && [u.absoluteString isEqual:[base stringByAppendingString:@"/connect/desktop/chats"]])
                [self returnToChats:nil];
            else if ([u.absoluteString isEqual:[base stringByAppendingString:@"/connect/account"]]) [self showHome:nil];
            else if ([u.absoluteString isEqual:[base stringByAppendingString:@"/connect/login/messages"]]) [self signInFromDirectory];
            else if ([u.absoluteString isEqual:[base stringByAppendingString:@"/connect/logout"]]) [self signOut];
        }
        return;
    }
    if ([v isKindOfClass:WorkspaceWebView.class] && ((WorkspaceWebView *)v).preparation) {
        WorkspaceWebView *source = (WorkspaceWebView *)v;
        NSURL *expected = [self.directory destination:source.workspaceKey kind:@"new" identifier:nil];
        BOOL allowed = [source.subject isEqual:self.directory.accountSubject] && [u isEqual:expected] &&
            action.targetFrame.mainFrame && !action.shouldPerformDownload;
        answer(allowed ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
        return;
    }
    if (v == self.personal && ![u.scheme isEqual:@"blob"]) {
        BOOL local = [self personalURL:u];
        answer(local ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
        if (!local && action.navigationType == WKNavigationTypeLinkActivated && [u.scheme isEqual:@"https"])
            [NSWorkspace.sharedWorkspace openURL:u];
        return;
    }
    if (v == self.home) {
        answer(u.isFileURL && [u.path isEqual:self.homeFile.path] ? WKNavigationActionPolicyAllow
                                                                  : WKNavigationActionPolicyCancel);
        return;
    }
    if ([u.scheme isEqual:@"blob"]) {
        answer(action.shouldPerformDownload ? WKNavigationActionPolicyDownload
                                            : WKNavigationActionPolicyAllow);
        return;
    }
    NSString *host = u.host.lowercaseString;
    BOOL ours = [host isEqual:[NSURL URLWithString:self.origin].host];
    if ([v isKindOfClass:WorkspaceWebView.class] && ((WorkspaceWebView *)v).device) {
        NSURL *local = self.host[@"local"] ? [NSURL URLWithString:self.host[@"local"]] : nil;
        if ([u.scheme isEqual:@"https"] && [host isEqual:local.host] && [u.port isEqual:local.port] && !u.user && !u.password) {
            answer(action.shouldPerformDownload ? WKNavigationActionPolicyDownload : WKNavigationActionPolicyAllow);
            return;
        }
        answer(WKNavigationActionPolicyCancel);
        if (v == self.web && ours && [self.directory workspaceURL:u.absoluteString])
            [self openWeb:u];
        else if (action.navigationType == WKNavigationTypeLinkActivated && [u.scheme isEqual:@"https"])
            [NSWorkspace.sharedWorkspace openURL:u];
        return;
    }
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
- (void)webView:(WKWebView *)v didStartProvisionalNavigation:(WKNavigation *)nav {
    if (v != self.web && [v isKindOfClass:WorkspaceWebView.class]) {
        if (nav && nav == ((WorkspaceWebView *)v).preparation) return;
        [self.recentViews removeObject:(WorkspaceWebView *)v];
        ((WorkspaceWebView *)v).workspaceKey = nil;
    }
    if (v != self.web)
        return;
    if (nav && nav == self.currentNavigation && self.web.workspaceKey) return;
    if (self.requestedNavigation && nav != self.requestedNavigation)
        return;
    self.requestedNavigation = nil;
    self.currentNavigation = nav;
    self.documentRevision++;
    self.documentReady = NO;
    self.web.workspaceKey = self.web.subject = nil;
    self.web.shellReady = NO;
    self.synced = self.readingDirectory = self.checkedAccount = NO;
    self.activeKey = nil;
    if (self.content.subviews.lastObject == v)
        self.bar.hidden = NO;
}
- (void)webView:(WKWebView *)v didFinishNavigation:(WKNavigation *)nav {
    if (v == self.messages) {
        if (self.messagesStatus.superview && [self messagesURL:v.URL mainFrame:YES]) [self display:v];
        [self drawDirectory];
        return;
    }
    if (v != self.web || nav != self.currentNavigation)
        return;
    NSURL *u = [self.directory workspaceURL:v.URL.absoluteString];
    self.browser.enabled = (u != nil);
    self.back.enabled = YES;
    if ([v.URL.host isEqual:[NSURL URLWithString:self.origin].host] &&
        [v.URL.path isEqual:@"/connect/logout"]) {
        [self signOut];
        return;
    }
    self.documentReady = u != nil || [self.directory isDeviceURL:v.URL];
    [self readDirectory];
}
- (void)messagesFailed {
    BOOL visible = self.inMessages;
    [self closeMessages];
    [self drawDirectory];
    if (visible) [self messagesStatus:@"Couldn’t open the conversation. Check your connection and try again."];
}
- (void)webView:(WKWebView *)v didFailNavigation:(WKNavigation *)nav withError:(NSError *)e {
    if (v == self.messages && e.code != NSURLErrorCancelled) [self messagesFailed];
}
- (void)webView:(WKWebView *)v didFailProvisionalNavigation:(WKNavigation *)nav withError:(NSError *)e {
    if (v == self.messages) {
        if (e.code != NSURLErrorCancelled) [self messagesFailed];
        return;
    }
    if ([v isKindOfClass:WorkspaceWebView.class] && ((WorkspaceWebView *)v).preparation) {
        [self.recentViews removeObject:(WorkspaceWebView *)v];
        return;
    }
    if (v == self.personal && e.code != NSURLErrorCancelled) {
        [self personalFailure:e.localizedDescription];
        return;
    }
    if (v != self.web || (nav != self.currentNavigation && nav != self.requestedNavigation) ||
        e.code == NSURLErrorCancelled)
        return;
    if (v.superview || self.openingKey) {
        [self showHome:nil];
        [self showError:e.localizedDescription];
    }
}
- (void)webViewWebContentProcessDidTerminate:(WKWebView *)view {
    if (view == self.messages) { [self messagesFailed]; return; }
    if (view == self.personal) { [view reload]; return; }
    if (![view isKindOfClass:WorkspaceWebView.class])
        return;
    ((WorkspaceWebView *)view).workspaceKey = nil;
    [self.recentViews removeObject:(WorkspaceWebView *)view];
    if (view == self.web && (view.superview || self.openingKey)) {
        [self showHome:nil];
        [self showError:@"The host disconnected. Select it to reconnect."];
    }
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
    if (v == self.messages) {
        BOOL allowed = [self messagesURL:response.response.URL mainFrame:response.forMainFrame] &&
            response.canShowMIMEType && [response.response isKindOfClass:NSHTTPURLResponse.class] &&
            [(NSHTTPURLResponse *)response.response statusCode] == 200 && [response.response.MIMEType isEqual:@"text/html"];
        answer(allowed ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
        if (!allowed && response.forMainFrame) [self messagesFailed];
        return;
    }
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
        [appMenu addItemWithTitle:@"New Chat" action:@selector(startChatHome:) keyEquivalent:@"n"].target = delegate;
        [appMenu addItemWithTitle:@"Hosts" action:@selector(showWorkspaces:) keyEquivalent:@"1"].target =
            delegate;
        [appMenu addItemWithTitle:@"Hosting…" action:@selector(showHosting:) keyEquivalent:@""].target =
            delegate;
        [appMenu addItemWithTitle:@"Back" action:@selector(goBack:) keyEquivalent:@"["].target = delegate;
        [appMenu addItemWithTitle:@"Open in Browser" action:@selector(inBrowser:) keyEquivalent:@""].target =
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
