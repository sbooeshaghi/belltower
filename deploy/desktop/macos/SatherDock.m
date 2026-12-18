#import "SatherDock.h"
#import <AppKit/AppKit.h>
#import <math.h>

// Optical detail follows apparent size. AppKit draws the vector into the
// Dock's graphics context at its own backing scale.
static NSInteger variant(CGFloat points) {
    if (points >= 192) return 256;
    if (points >= 112) return 128;
    if (points >= 56) return 64;
    if (points >= 40) return 48;
    return points >= 24 ? 32 : 16;
}

static double ease(double x) {
    return .5 - .5 * cos(M_PI * fmin(1, fmax(0, x)));
}

static double wave(double t, double damping, double frequency) {
    return exp(-damping * t) * (cos(frequency * t) + damping / frequency * sin(frequency * t));
}

// The clapper rotates relative to the swinging bell, as in Ring.html.
static NSPoint swing(double t) {
    if (t <= -.20 || t >= 1.05) return NSZeroPoint;
    if (t < 0) {
        double lift = ease((t + .20) / .20);
        return NSMakePoint(-16.5 * lift, 13 * lift - 36 * ease((t + .092) / .092));
    }
    double end = 1 - ease((t - .78) / .27);
    return NSMakePoint(-16.5 * wave(t, 3.45, 11.5) * end, -23 * wave(t, 6.15, 22) * end);
}

// AppKit omits nested <use> elements in the pair of side bells.
// Inline the two inner references once, keeping the supplied drawing paths.
static NSString *expandSideBells(NSString *svg) {
    if (![svg containsString:@"#side-bell"]) return svg;
    NSRange start = [svg rangeOfString:@"<g id=\"side-bell\">"];
    if (start.location == NSNotFound) return svg;
    NSUInteger offset = NSMaxRange(start);
    NSRange end = [svg rangeOfString:@"</g>" options:0 range:NSMakeRange(offset, svg.length-offset)];
    if (end.location == NSNotFound) return svg;
    NSString *bell = [svg substringWithRange:NSMakeRange(offset, end.location-offset)];
    for (NSNumber *y in @[@0, @17]) {
        NSString *use = [NSString stringWithFormat:@"<use xlink:href=\"#side-bell\" transform=\"translate(0 %@)\"/>", y];
        NSString *group = [NSString stringWithFormat:@"<g transform=\"translate(0 %@)\">%@</g>", y, bell];
        svg = [svg stringByReplacingOccurrencesOfString:use withString:group];
    }
    return svg;
}

static NSString *movingBell(NSString *svg, NSInteger size, NSPoint angle) {
    if (size < 48 || NSEqualPoints(angle, NSZeroPoint)) return svg;
    // In the small artwork the hanger and bell share a path. Keep the
    // hanger fixed, splitting at the shoulder of the optical variant.
    if (size == 48) {
        return [svg stringByReplacingOccurrencesOfString:@"M23.5 21H24.5V24Q"
             withString:[NSString stringWithFormat:@"M23.5 21H24.5V25H23.5Z\"/>"
                "<path transform=\"rotate(%f 24 25.2)\" d=\"M23.5 24H24.5Q", angle.x]];
    }
    if (size == 64) {
        svg = [svg stringByReplacingOccurrencesOfString:@"M31.5 27H32.5V32Q"
              withString:[NSString stringWithFormat:@"M31.5 27H32.5V33.2H31.5Z\"/>"
                "<path transform=\"rotate(%f 32 33.6)\" d=\"M31.5 32H32.5Q", angle.x]];
        return [svg stringByReplacingOccurrencesOfString:@"<circle cx=\"32\" cy=\"36\""
            withString:[NSString stringWithFormat:@"<circle transform=\"rotate(%f 32 33.6)\" cx=\"32\" cy=\"36\"",
                angle.x + angle.y]];
    }
    svg = [svg stringByReplacingOccurrencesOfString:@"translate(128 135)"
        withString:[NSString stringWithFormat:@"translate(128 135) rotate(%f 0 4.25)", angle.x]];
    return [svg stringByReplacingOccurrencesOfString:@"<circle cx=\"0\" cy=\"12.75\""
        withString:[NSString stringWithFormat:@"<circle transform=\"rotate(%f 0 4.25)\" cx=\"0\" cy=\"12.75\"", angle.y]];
}

@implementation SatherDock {
    NSDictionary<NSNumber *, NSString *> *_art;
    NSImageView *_view;
    __weak NSImageView *_login;
    NSTimer *_minute;
    NSTimer *_animation;
    double _strike;
    CGFloat _points;
    NSDateComponents *_clock;
}

- (instancetype)initWithResources:(NSURL *)resources {
    if ((self = [super init])) {
        NSMutableDictionary *art = [NSMutableDictionary dictionary];
        for (NSNumber *size in @[@16, @32, @48, @64, @128, @256]) {
            NSString *name = size.integerValue == 256 ? @"Sather.svg" :
                [NSString stringWithFormat:@"Sather-%@.svg", size];
            NSURL *file = [[resources URLByAppendingPathComponent:@"Sather"] URLByAppendingPathComponent:name];
            art[size] = expandSideBells([NSString stringWithContentsOfURL:file encoding:NSUTF8StringEncoding error:nil]);
        }
        _art = art;
    }
    return self;
}

- (NSImage *)imageAtSize:(CGFloat)points hour:(NSInteger)hour minute:(NSInteger)minute time:(double)t {
    NSInteger size = variant(points);
    NSString *svg = _art[@(size)];
    if (!svg) return nil;
    svg = [svg stringByReplacingOccurrencesOfString:@"rotate(305)"
            withString:[NSString stringWithFormat:@"rotate(%.1f)", (hour % 12) * 30 + minute * .5]];
    svg = [svg stringByReplacingOccurrencesOfString:@"rotate(60)\" d=\"M0 0V"
            withString:[NSString stringWithFormat:@"rotate(%ld)\" d=\"M0 0V", (long)minute * 6]];
    svg = movingBell(svg, size, swing(t));
    NSImage *image = [[NSImage alloc] initWithData:[svg dataUsingEncoding:NSUTF8StringEncoding]];
    image.cacheMode = NSImageCacheNever;
    return image;
}

- (NSDockTile *)tile { return NSApp.dockTile; }
- (BOOL)reduceMotion { return NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion; }

- (void)displayAtTime:(double)t {
    NSImage *image = [self imageAtSize:_points hour:_clock.hour minute:_clock.minute time:t];
    if (image) {
        _view.image = image;
        [self.tile display];
    }
}

- (NSImageView *)loginMark {
    NSImage *image = [self imageAtSize:64 hour:_clock.hour minute:_clock.minute time:1.05];
    if (!image) return nil;
    NSImageView *mark = [NSImageView imageViewWithImage:image];
    mark.accessibilityElement = NO;
    _login = mark;
    return mark;
}

- (void)refresh:(NSNotification *)note {
    if (![NSThread isMainThread]) {
        dispatch_async(dispatch_get_main_queue(), ^{ [self refresh:note]; });
        return;
    }
    if (!_view) return;
    NSDate *now = NSDate.date;
    _clock = [NSCalendar.currentCalendar components:NSCalendarUnitHour | NSCalendarUnitMinute fromDate:now];
    if (_login) _login.image = [self imageAtSize:64 hour:_clock.hour minute:_clock.minute time:1.05];
    // The Dock can request a larger canvas to allow for magnification.
    NSNumber *preferred = [NSUserDefaults.standardUserDefaults persistentDomainForName:@"com.apple.dock"][@"tilesize"];
    _points = preferred.doubleValue > 0 ? MIN(preferred.doubleValue, self.tile.size.width) : self.tile.size.width;
    [self displayAtTime:_animation ? NSProcessInfo.processInfo.systemUptime - _strike : 1.05];
    [_minute invalidate];
    NSTimeInterval delay = 60 - fmod(now.timeIntervalSince1970, 60) + .02;
    __weak SatherDock *weak = self;
    _minute = [NSTimer timerWithTimeInterval:delay repeats:NO block:^(__unused NSTimer *timer) {
        [weak refresh:nil];
    }];
    [NSRunLoop.mainRunLoop addTimer:_minute forMode:NSRunLoopCommonModes];
}

- (void)start {
    if (_view || !_art.count) return;
    _view = [[NSImageView alloc] initWithFrame:(NSRect){NSZeroPoint, self.tile.size}];
    _view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    _view.imageScaling = NSImageScaleProportionallyUpOrDown;
    self.tile.contentView = _view;
    for (NSString *name in @[NSSystemClockDidChangeNotification, NSSystemTimeZoneDidChangeNotification]) {
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(refresh:) name:name object:nil];
    }
    [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self selector:@selector(refresh:)
        name:NSWorkspaceDidWakeNotification object:nil];
    [self refresh:nil];
    if (!_view.image) [self stop];
}

- (void)ring {
    if (!_view || self.reduceMotion || variant(_points) < 48) return;
    _strike = NSProcessInfo.processInfo.systemUptime + .20;
    if (_animation) return;
    __weak SatherDock *weak = self;
    _animation = [NSTimer timerWithTimeInterval:1.0/60 repeats:YES block:^(NSTimer *timer) {
        SatherDock *dock = weak;
        if (!dock) { [timer invalidate]; return; }
        double t = dock.reduceMotion ? 1.05 : NSProcessInfo.processInfo.systemUptime - dock->_strike;
        [dock displayAtTime:t];
        if (t >= 1.05) {
            [timer invalidate];
            dock->_animation = nil;
        }
    }];
    [NSRunLoop.mainRunLoop addTimer:_animation forMode:NSRunLoopCommonModes];
}

- (void)stop {
    if (!_view) return;
    [NSNotificationCenter.defaultCenter removeObserver:self];
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
    [_minute invalidate];
    [_animation invalidate];
    _minute = _animation = nil;
    if (self.tile.contentView == _view) {
        self.tile.contentView = nil;
        [self.tile display];
    }
    _view = nil;
}

@end
