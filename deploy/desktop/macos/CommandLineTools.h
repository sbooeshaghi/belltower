#import <Foundation/Foundation.h>

// Only the native app chooses the sources and destination. A status check
// never creates directories or changes an existing command.
NSDictionary *BTCommandLineTools(NSURL *resources, NSURL *home, BOOL install);
