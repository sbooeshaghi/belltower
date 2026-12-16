#import "CommandLineTools.h"
#include <unistd.h>

NSDictionary *BTCommandLineTools(NSURL *resources, NSURL *home, BOOL install) {
    NSFileManager *files = NSFileManager.defaultManager;
    NSURL *helpers = [resources.URLByDeletingLastPathComponent URLByAppendingPathComponent:@"Helpers"];
    NSURL *bin = [home URLByAppendingPathComponent:@".local/bin"];
    if ([helpers.path.pathComponents containsObject:@"AppTranslocation"])
        return @{@"state": @"unavailable", @"message": @"Move Belltower to Applications and reopen it first."};

    NSArray *commands = @[@"belltower", @"bt-record"];
    for (NSString *name in [commands arrayByAddingObjectsFromArray:@[@"bt-server", @"bt-tui"]]) {
        if (![files isExecutableFileAtPath:[helpers URLByAppendingPathComponent:name].path])
            return @{@"state": @"unavailable", @"message": @"This copy of Belltower is missing command-line tools."};
    }

    // Check both commands before writing either one, including dangling links.
    NSMutableArray<NSString *> *missing = [NSMutableArray array];
    NSMutableArray<NSString *> *conflicts = [NSMutableArray array];
    for (NSString *name in commands) {
        NSString *path = [bin URLByAppendingPathComponent:name].path;
        NSString *target = [files destinationOfSymbolicLinkAtPath:path error:NULL];
        if ([target isEqual:[helpers URLByAppendingPathComponent:name].path]) continue;
        if (target || [files fileExistsAtPath:path])
            [conflicts addObject:name];
        else
            [missing addObject:name];
    }
    if (conflicts.count)
        return @{@"state": @"conflict", @"message": [NSString stringWithFormat:
            @"Keeping the existing %@ in ~/.local/bin.", [conflicts componentsJoinedByString:@" and "]]};
    if (!missing.count) return @{@"state": @"installed"};
    if (!install) return @{@"state": @"available"};

    if (![files createDirectoryAtURL:bin withIntermediateDirectories:YES attributes:nil error:NULL])
        return @{@"state": @"error", @"message": @"Couldn’t create ~/.local/bin. Check its permissions."};
    NSMutableArray<NSString *> *created = [NSMutableArray array];
    for (NSString *name in missing) {
        NSString *path = [bin URLByAppendingPathComponent:name].path;
        NSString *source = [helpers URLByAppendingPathComponent:name].path;
        // symlink creation is exclusive, even if a file appeared after confirmation.
        if (![files createSymbolicLinkAtPath:path withDestinationPath:source error:NULL]) {
            for (NSString *previous in created) {
                NSString *link = [bin URLByAppendingPathComponent:previous].path;
                if ([[files destinationOfSymbolicLinkAtPath:link error:NULL]
                        isEqual:[helpers URLByAppendingPathComponent:previous].path])
                    unlink(link.fileSystemRepresentation);
            }
            return @{@"state": @"error", @"message": [NSString stringWithFormat:
                @"Couldn’t link ~/.local/bin/%@. Check the folder and try again.", name]};
        }
        [created addObject:name];
    }
    return @{@"state": @"installed"};
}
