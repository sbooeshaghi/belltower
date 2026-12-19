#import "WorkspaceDirectory.h"

static BOOL isID(NSString *value) {
    return [value isKindOfClass:NSString.class] && value.length == 36 &&
           [[NSUUID alloc] initWithUUIDString:value];
}
static BOOL isText(id value) { return [value isKindOfClass:NSString.class] && [value length] > 0; }
static BOOL isChatItem(NSDictionary *item) {
    if (![item isKindOfClass:NSDictionary.class] || !isText(item[@"title"])) return NO;
    NSString *kind = item[@"kind"], *identifier = item[@"id"];
    return ([kind isEqual:@"chat"] && isID(identifier)) ||
           ([kind isEqual:@"dm"] && isText(identifier) && identifier.length <= 256);
}

@implementation WorkspaceDirectory {
    NSString *_origin;
    // Persist the shortcuts by subject. Only a fresh identity check selects a directory.
    NSString *_accountSubject;
    NSString *_deviceKey;
    NSUserDefaults *_defaults;
    NSURL *_deviceURL, *_deviceRoute;
}
- (instancetype)initWithOrigin:(NSString *)origin defaults:(NSUserDefaults *)defaults {
    if ((self = [super init])) {
        _origin = [origin copy];
        _defaults = defaults;
    }
    return self;
}
- (NSURL *)workspaceURL:(NSString *)input {
    if (!isText(input))
        return nil;
    NSURLComponents *url = [NSURLComponents componentsWithString:input];
    if ([url.scheme.lowercaseString isEqual:@"belltower"])
        url.scheme = @"https";
    if (![url.scheme.lowercaseString isEqual:@"https"] || url.user || url.password || url.port ||
        ![url.host.lowercaseString isEqual:[NSURL URLWithString:_origin].host.lowercaseString] ||
        ![url.percentEncodedPath hasPrefix:@"/connect/"] ||
        [url.percentEncodedPath rangeOfString:@"^/connect/[0-9a-f]{64}/workspace$"
                                      options:NSRegularExpressionSearch]
                .location == NSNotFound)
        return nil;
    return url.URL;
}
- (NSURL *)route:(NSURL *)url {
    if ([self isDeviceURL:url])
        return _deviceRoute;
    if (![self workspaceURL:url.absoluteString])
        return nil;
    return [NSURL URLWithString:[_origin stringByAppendingString:url.path]];
}
- (void)useDeviceProfile:(NSString *)profile {
    // Native verification survives a temporary recheck of the joined-host account.
    _deviceKey = isText(profile) ? [@"deviceWorkspaces." stringByAppendingString:profile] : nil;
    _deviceURL = _deviceRoute = nil;
}
- (void)setDeviceURL:(NSURL *)url route:(NSURL *)route {
    _deviceRoute = [self route:route];
    _deviceURL = _deviceRoute && [url.host isEqual:@"127.0.0.1"] && [url.scheme isEqual:@"https"] &&
        url.port && [url.path isEqual:@"/workspace"] && !url.user && !url.password && !url.query && !url.fragment ? url : nil;
}
- (BOOL)isDeviceURL:(NSURL *)url {
    return _deviceURL && [url.scheme isEqual:_deviceURL.scheme] && [url.host isEqual:_deviceURL.host] &&
        [url.port isEqual:_deviceURL.port] && [url.path isEqual:_deviceURL.path] && !url.user && !url.password;
}
- (NSURL *)deviceDestination:(NSURL *)url {
    if (!_deviceURL) return nil;
    NSURLComponents *dest = [NSURLComponents componentsWithURL:_deviceURL resolvingAgainstBaseURL:NO];
    NSURLComponents *source = url ? [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO] : nil;
    dest.percentEncodedQuery = source.percentEncodedQuery;
    dest.percentEncodedFragment = source.percentEncodedFragment;
    return dest.URL;
}
- (NSString *)keyAt:(NSURL *)url space:(NSString *)space {
    NSURL *route = [self route:url];
    return route && isID(space)
               ? [NSString stringWithFormat:@"%@?space=%@", route.absoluteString, space.lowercaseString]
               : nil;
}
- (NSArray *)accountEntries {
    NSString *subject = _accountSubject;
    return subject ? [_defaults dictionaryForKey:@"workspaceDirectory"][subject] ?: @[] : @[];
}
- (NSArray *)deviceEntries {
    return _deviceKey ? [_defaults arrayForKey:_deviceKey] ?: @[] : @[];
}
- (BOOL)isDeviceKey:(NSString *)key {
    return [[self.deviceEntries valueForKey:@"key"] containsObject:key];
}
- (NSArray<NSDictionary *> *)entries {
    NSMutableArray *all = [self.deviceEntries mutableCopy];
    NSSet *device = [NSSet setWithArray:[all valueForKey:@"key"]];
    for (NSDictionary *row in self.accountEntries)
        if (![device containsObject:row[@"key"]]) [all addObject:row];
    return all;
}
- (void)store:(NSArray *)entries device:(BOOL)device {
    if (device) {
        if (_deviceKey && ![entries isEqual:self.deviceEntries]) [_defaults setObject:entries forKey:_deviceKey];
        return;
    }
    NSString *subject = _accountSubject;
    if (!subject || [entries isEqual:self.accountEntries])
        return;
    NSMutableDictionary *accounts =
        [[_defaults dictionaryForKey:@"workspaceDirectory"] mutableCopy] ?: [NSMutableDictionary new];
    accounts[subject] = entries;
    [_defaults setObject:accounts forKey:@"workspaceDirectory"];
}
- (void)signOut {
    _accountSubject = nil;
}
- (NSString *)accountSubject { return _accountSubject; }
- (void)useAccount:(NSString *)subject {
    _accountSubject = isText(subject) ? [subject copy] : nil;
}
- (NSURL *)entryURL:(NSString *)key {
    for (NSDictionary *row in self.entries) {
        if (![row[@"key"] isEqual:key])
            continue;
        NSURLComponents *url = [NSURLComponents componentsWithString:key];
        if (isText(row[@"peer"]))
            url.fragment = [@"dm/" stringByAppendingString:row[@"peer"]];
        else if (isID(row[@"task"]))
            url.queryItems = [url.queryItems arrayByAddingObject:[NSURLQueryItem queryItemWithName:@"task" value:row[@"task"]]];
        NSURL *dest = [self workspaceURL:url.string];
        return [row[@"device"] boolValue] && _deviceURL ? [self deviceDestination:dest] : dest;
    }
    return nil;
}
- (NSURL *)destination:(NSString *)key kind:(NSString *)kind identifier:(NSString *)identifier {
    NSURL *known = [self entryURL:key];
    if (!known) return nil;
    NSURLComponents *url = [NSURLComponents componentsWithString:key];
    if ([kind isEqual:@"new"]) {
        for (NSDictionary *entry in self.entries)
            if ([entry[@"key"] isEqual:key] && [entry[@"chatOnly"] boolValue]) return nil;
        url.fragment = @"new-chat";
    }
    else {
        BOOL found = NO;
        for (NSDictionary *entry in self.entries) if ([entry[@"key"] isEqual:key])
            for (NSDictionary *item in (entry[@"catalog"] ?: entry[@"recent"] ?: @[]))
                if ([item[@"kind"] isEqual:kind] && [item[@"id"] isEqual:identifier]) found = YES;
        if (!found) return nil;
        if ([kind isEqual:@"dm"]) url.fragment = [@"dm/" stringByAppendingString:identifier];
        else if ([kind isEqual:@"chat"] && isID(identifier))
            url.queryItems = [url.queryItems arrayByAddingObject:[NSURLQueryItem queryItemWithName:@"task" value:identifier]];
        else return nil;
    }
    return [self isDeviceURL:known] ? [self deviceDestination:url.URL] : url.URL;
}
- (void)rememberRecent:(NSArray *)items workspace:(NSString *)key {
    if (![items isKindOfClass:NSArray.class] || items.count > 40) return;
    NSMutableArray *clean = [NSMutableArray new];
    for (NSDictionary *item in items) {
        if (!isChatItem(item) || ![item[@"opened"] isKindOfClass:NSNumber.class]) return;
        NSString *kind = item[@"kind"], *identifier = item[@"id"], *title = item[@"title"];
        [clean addObject:@{@"kind":kind, @"id":identifier, @"title":[title substringToIndex:MIN(title.length, 256)],
                           @"opened":item[@"opened"]}];
    }
    BOOL device = [self isDeviceKey:key];
    NSMutableArray *rows = [(device ? self.deviceEntries : self.accountEntries) mutableCopy];
    for (NSUInteger i = 0; i < rows.count; ++i) {
        if (![rows[i][@"key"] isEqual:key]) continue;
        NSMutableDictionary *row = [rows[i] mutableCopy]; row[@"recent"] = clean;
        rows[i] = row;
        [self store:rows device:device];
        return;
    }
}
- (BOOL)updateCatalog:(NSArray *)items space:(NSString *)space at:(NSURL *)url {
    NSString *key = [self keyAt:url space:space];
    if (!key || ![items isKindOfClass:NSArray.class]) return NO;
    BOOL device = [self isDeviceURL:url];
    NSMutableArray *entries = [(device ? self.deviceEntries : self.accountEntries) mutableCopy];
    for (NSUInteger i = 0; i < entries.count; ++i) {
        if (![entries[i][@"key"] isEqual:key]) continue;
        NSMutableArray *catalog = [NSMutableArray arrayWithCapacity:items.count];
        for (NSDictionary *item in items) {
            if (!isChatItem(item) || ![item[@"updated"] isKindOfClass:NSNumber.class]) return NO;
            NSString *title = item[@"title"];
            NSString *folder = [item[@"folder"] isKindOfClass:NSString.class] ? [item[@"folder"] lastPathComponent] : @"";
            [catalog addObject:@{@"kind":item[@"kind"], @"id":item[@"id"],
                                 @"self":@([item[@"self"] isEqual:@YES]),
                                 @"humanCount":@([item[@"humanCount"] isKindOfClass:NSNumber.class] ? MAX(1,[item[@"humanCount"] integerValue]) : 1),
                                 @"agentCount":@([item[@"agentCount"] isKindOfClass:NSNumber.class] ? MAX(1,[item[@"agentCount"] integerValue]) : 1),
                                 @"accountTask":@([item[@"accountTask"] isEqual:@YES]),
                                 @"peopleOnly":@([item[@"peopleOnly"] isEqual:@YES]), @"folder":[folder substringToIndex:MIN(folder.length,256)],
                                 @"title":[title substringToIndex:MIN(title.length,256)], @"updated":item[@"updated"]}];
        }
        if ([catalog isEqual:entries[i][@"catalog"]]) return NO;
        NSMutableDictionary *entry = [entries[i] mutableCopy];
        entry[@"catalog"] = catalog;
        entries[i] = entry;
        [self store:entries device:device];
        return YES;
    }
    return NO;
}
- (BOOL)reconcile:(NSDictionary *)snapshot at:(NSURL *)url {
    NSURL *route = [self route:url];
    NSString *subject = snapshot[@"subject"];
    BOOL device = [self isDeviceURL:url];
    NSArray *spaces = snapshot[@"spaces"];
    if (!route || !isText(subject) || ![spaces isKindOfClass:NSArray.class])
        return NO;
    NSMutableDictionary *fresh = [NSMutableDictionary new];
    NSMutableArray *order = [NSMutableArray new];
    for (NSDictionary *space in spaces) {
        if (![space isKindOfClass:NSDictionary.class])
            return NO;
        NSString *key = [self keyAt:route space:space[@"id"]];
        if (!key || fresh[key] || !isText(space[@"name"]) || !isText(space[@"owner"]))
            return NO;
        NSString *label = [space[@"owner"] isEqual:subject] ? @"You" : space[@"ownerName"];
        fresh[key] = @{
            @"key" : key,
            @"route" : route.absoluteString,
            @"name" : space[@"name"],
            @"chatOnly" : @([space[@"chatOnly"] isEqual:@YES]), @"hostFolders" : @([space[@"hostFolders"] isEqual:@YES]), @"isolated" : @([space[@"isolated"] isEqual:@YES]),
            @"native" : @([space[@"native"] isEqual:@YES]), @"canCreate" : @([space[@"canCreate"] isEqual:@YES]),
            @"hostName" : isText(space[@"hostName"]) ? space[@"hostName"] : @"",
            @"owner" : space[@"owner"],
            @"ownerName" : isText(label) ? label : space[@"owner"],
            @"device" : @(device), @"sharing" : @([space[@"sharing"] boolValue])
        };
        [order addObject:key];
    }
    if (!device) [self useAccount:subject];
    NSMutableArray *next = [NSMutableArray new];
    NSArray *old = device ? self.deviceEntries : self.accountEntries;
    for (NSDictionary *row in old) {
        if (![row[@"route"] isEqual:route.absoluteString]) {
            if (!device) [next addObject:row];
            continue;
        }
        NSString *key = row[@"key"];
        if (!fresh[key])
            continue;
        NSMutableDictionary *merged = [row mutableCopy];
        [merged addEntriesFromDictionary:fresh[key]];
        [merged removeObjectForKey:@"pins"];
        if ([merged[@"ownerName"] isEqual:merged[@"owner"]] && [row[@"owner"] isEqual:merged[@"owner"]] &&
            row[@"ownerName"])
            merged[@"ownerName"] = row[@"ownerName"];
        [next addObject:merged];
        [fresh removeObjectForKey:key];
    }
    for (NSString *key in order)
        if (fresh[key])
            [next addObject:fresh[key]];
    [self store:next device:device];
    if (device) {
        // A deleted local workspace must not reappear as a joined shortcut.
        NSArray *joined = [self.accountEntries filteredArrayUsingPredicate:
            [NSPredicate predicateWithFormat:@"NOT (key IN %@)", [next valueForKey:@"key"]]];
        [self store:joined device:NO];
    }
    return YES;
}
- (void)visitDraft:(NSString *)key {
    for (NSDictionary *entry in self.entries) {
        if ([entry[@"key"] isEqual:key]) {
            [self visit:key task:entry[@"task"] peer:entry[@"peer"]];
            return;
        }
    }
}
- (void)visit:(NSString *)key task:(NSString *)task peer:(NSString *)peer {
    BOOL device = [self isDeviceKey:key];
    NSMutableArray *next = [(device ? self.deviceEntries : self.accountEntries) mutableCopy];
    for (NSUInteger i = 0; i < next.count; ++i) {
        if (![next[i][@"key"] isEqual:key])
            continue;
        NSMutableDictionary *row = [next[i] mutableCopy];
        if (isID(task))
            row[@"task"] = task.lowercaseString;
        else
            [row removeObjectForKey:@"task"];
        if (isText(peer) && peer.length <= 256)
            row[@"peer"] = peer;
        else
            [row removeObjectForKey:@"peer"];
        row[@"opened"] = @([NSDate date].timeIntervalSince1970);
        next[i] = row;
        [self store:next device:device];
        return;
    }
}
@end
