// Exercise the routed client in the same system WebKit engine as the Mac app.
#import <Cocoa/Cocoa.h>
#import <Security/Security.h>
#import <WebKit/WebKit.h>

@interface FixtureTrust : NSObject <WKNavigationDelegate>
@property(nonatomic, copy) NSData *certificate;
@property(nonatomic) NSInteger port;
@end

@implementation FixtureTrust
- (void)webView:(WKWebView *)view didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge
    completionHandler:(void (^)(NSURLSessionAuthChallengeDisposition, NSURLCredential *))complete {
    NSURLProtectionSpace *space = challenge.protectionSpace;
    SecTrustRef trust = space.serverTrust;
    if ([space.authenticationMethod isEqualToString:NSURLAuthenticationMethodServerTrust] && trust &&
        [space.host isEqualToString:@"127.0.0.1"] && space.port == self.port) {
        NSArray *chain = CFBridgingRelease(SecTrustCopyCertificateChain(trust));
        if (chain.count) {
            NSData *leaf = CFBridgingRelease(SecCertificateCopyData((__bridge SecCertificateRef)chain[0]));
            if ([self.certificate isEqualToData:leaf]) {
                complete(NSURLSessionAuthChallengeUseCredential, [NSURLCredential credentialForTrust:trust]);
                return;
            }
        }
    }
    complete(NSURLSessionAuthChallengeCancelAuthenticationChallenge, nil);
}
@end

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 3) return 2;
        NSURL *url = [NSURL URLWithString:@(argv[1])];
        if (![url.scheme isEqualToString:@"https"] || ![url.host isEqualToString:@"127.0.0.1"]) return 2;
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyProhibited];
        WKWebViewConfiguration *config = [WKWebViewConfiguration new];
        config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
        if (@available(macOS 14, *)) config.preferences.inactiveSchedulingPolicy = WKInactiveSchedulingPolicyNone;
        __attribute__((objc_precise_lifetime)) FixtureTrust *delegate = [FixtureTrust new];
        delegate.certificate = [NSData dataWithContentsOfFile:@(argv[2])];
        delegate.port = url.port.integerValue;
        if (!delegate.certificate.length) return 2;
        __attribute__((objc_precise_lifetime)) WKWebView *view =
            [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, 800, 600) configuration:config];
        view.navigationDelegate = delegate;
        [view loadRequest:[NSURLRequest requestWithURL:url]];
        [NSApp run];
    }
    return 0;
}
