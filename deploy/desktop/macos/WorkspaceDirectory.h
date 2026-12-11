#import <Foundation/Foundation.h>

// A device's navigation history. The workspace gateway remains authoritative for membership.
@interface WorkspaceDirectory : NSObject
- (instancetype)initWithOrigin:(NSString *)origin defaults:(NSUserDefaults *)defaults;
- (NSURL *)workspaceURL:(NSString *)input;
- (NSURL *)route:(NSURL *)url;
- (NSURL *)entryURL:(NSString *)key;
- (void)setDeviceURL:(NSURL *)url route:(NSURL *)route;
- (BOOL)isDeviceURL:(NSURL *)url;
- (BOOL)isDeviceKey:(NSString *)key;
- (NSURL *)deviceDestination:(NSURL *)url;
- (NSURL *)previousWorkspace;
- (BOOL)hasJoinedHistory;
- (void)rememberHost:(NSURL *)route;
- (NSArray<NSDictionary *> *)entries;
- (NSString *)accountSubject;
- (void)useAccount:(NSString *)subject;
- (void)signOut;
- (BOOL)reconcile:(NSDictionary *)snapshot at:(NSURL *)url;
- (NSString *)keyAt:(NSURL *)url space:(NSString *)space;
- (void)visit:(NSString *)key task:(NSString *)task peer:(NSString *)peer;
- (void)visitDraft:(NSString *)key;
- (void)rememberRecent:(NSArray *)items workspace:(NSString *)key;
- (BOOL)updateCatalog:(NSArray *)items space:(NSString *)space at:(NSURL *)url;
- (NSURL *)destination:(NSString *)key kind:(NSString *)kind identifier:(NSString *)identifier;
@end
