#import <Foundation/Foundation.h>

@class NSImageView;
@interface SatherDock : NSObject
- (instancetype)initWithResources:(NSURL *)resources;
- (void)start;
- (NSImageView *)loginMark;
- (void)ring;
- (void)stop;
@end
