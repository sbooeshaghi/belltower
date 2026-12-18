// clang -fobjc-arc -framework AppKit -framework Foundation SatherDock.m sather_test.m -o /tmp/sather-test
// /tmp/sather-test <Resources> <preview.png>
#import <AppKit/AppKit.h>
#import "SatherDock.h"
#import <assert.h>

@interface SatherDock (Testing)
- (NSImage *)imageAtSize:(CGFloat)size hour:(NSInteger)h minute:(NSInteger)m time:(double)t;
@end

// Keep the real Dock untouched, including when testing display and shutdown.
@interface TestTile : NSObject
@property NSView *contentView;
@property NSInteger displays;
@end
@implementation TestTile
- (NSSize)size { return NSMakeSize(128, 128); }
- (void)display { self.displays++; }
@end

@interface TestDock : SatherDock
@property TestTile *testTile;
@property BOOL reduceMotion;
@end
@implementation TestDock
- (NSDockTile *)tile { return (NSDockTile *)self.testTile; }
@end

static void checkLifecycle(TestDock *dock) {
    TestTile *tile = [TestTile new];
    dock.testTile = tile;
    [dock start];
    [dock start];
    assert(tile.contentView && tile.displays == 1);
    for (NSString *name in @[NSSystemClockDidChangeNotification, NSSystemTimeZoneDidChangeNotification]) {
        [NSNotificationCenter.defaultCenter postNotificationName:name object:nil];
    }
    [NSWorkspace.sharedWorkspace.notificationCenter postNotificationName:NSWorkspaceDidWakeNotification object:nil];
    assert(tile.displays == 4);
    [dock setValue:@128 forKey:@"points"]; // Independent of this Mac's Dock size.
    dock.reduceMotion = YES;
    [dock ring];
    assert(![dock valueForKey:@"animation"]);
    dock.reduceMotion = NO;
    [dock ring];
    NSTimer *swing = [dock valueForKey:@"animation"];
    assert(swing.valid);
    [dock ring];
    assert(swing == [dock valueForKey:@"animation"]);
    [dock setValue:@(NSProcessInfo.processInfo.systemUptime - 1.06) forKey:@"strike"];
    [swing fire];
    assert(!swing.valid && tile.displays == 5);
    [dock ring];
    swing = [dock valueForKey:@"animation"];
    NSTimer *minute = [dock valueForKey:@"minute"];
    assert(swing.valid && minute.valid);
    [dock stop];
    assert(!tile.contentView && !swing.valid && !minute.valid);
    NSInteger stopped = tile.displays;
    [NSNotificationCenter.defaultCenter postNotificationName:NSSystemClockDidChangeNotification object:nil];
    assert(tile.displays == stopped);
}

static NSBitmapImageRep *bitmap(NSInteger w, NSInteger h) {
    return [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:w pixelsHigh:h
        bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace
        bytesPerRow:w*4 bitsPerPixel:32];
}

static NSData *draw(NSImage *image, NSInteger pixels) {
    assert(image && image.valid);
    NSBitmapImageRep *rep = bitmap(pixels, pixels);
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
    [image drawInRect:NSMakeRect(0, 0, pixels, pixels)];
    [NSGraphicsContext restoreGraphicsState];
    return [NSData dataWithBytes:rep.bitmapData length:rep.bytesPerRow * pixels];
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        assert(argc == 3);
        TestDock *dock = [[TestDock alloc] initWithResources:[NSURL fileURLWithPath:@(argv[1])]];
        NSBitmapImageRep *sheet = bitmap(946, 820);
        NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithBitmapImageRep:sheet];
        [NSColor.darkGrayColor setFill];
        NSRectFill(NSMakeRect(0, 0, 946, 820));
        for (int row=0; row<3; row++) {
            int x=12;
            for (NSNumber *n in @[@192, @128, @64, @48, @32, @16]) {
                NSInteger size = n.integerValue, px = size*2;
                NSImage *rest = [dock imageAtSize:size hour:10 minute:10 time:-.2];
                NSImage *strike = [dock imageAtSize:size hour:10 minute:10 time:0];
                NSImage *later = [dock imageAtSize:size hour:3 minute:30 time:1.05];
                NSImage *final = [dock imageAtSize:size hour:10 minute:10 time:1.05];
                NSData *before = draw(rest, px);
                if (size >= 128) {
                    const unsigned char *pixels = before.bytes;
                    for (int x=105; x<=151; x+=46) {
                        for (int y=135; y<=152; y+=17) {
                            assert(pixels[4*((y*px/256)*px+x*px/256)+1] > 200);
                        }
                    }
                }
                assert([before isEqual:draw(final, px)]);
                assert([before isEqual:draw(later, px)] == (size == 16));
                assert([before isEqual:draw(strike, px)] == (size < 48));
                NSImage *frame = row == 0 ? rest : row == 1 ? strike : later;
                [frame drawInRect:NSMakeRect(x, 820 - 272 * row - 138 - MIN(128, size), MIN(256, px), MIN(256, px))];
                x += MIN(256, px) + 20;
            }
        }
        NSData *png = [sheet representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        assert([png writeToFile:@(argv[2]) atomically:YES]);
        checkLifecycle(dock);
    }
    return 0;
}
