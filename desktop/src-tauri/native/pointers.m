#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import "pointers.h"

// Native panels only. There is deliberately no JavaScript context, HTML,
// clipboard access, keyboard handling, pointer synthesis or URL navigation.
@interface SoftConnectPointerPanel : NSPanel
@end
@implementation SoftConnectPointerPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

@interface SoftConnectPointerView : NSView
@property(nonatomic, copy) NSString *caption;
@property(nonatomic, strong) NSColor *tint;
@property(nonatomic) BOOL leftward;
@property(nonatomic) BOOL upward;
@end

@implementation SoftConnectPointerView
- (BOOL)isFlipped { return YES; }
- (NSView *)hitTest:(NSPoint)point { (void)point; return nil; }

- (void)drawRect:(NSRect)dirty {
    NSRectFillUsingOperation(dirty, NSCompositingOperationClear);
    CGFloat x = self.leftward ? self.bounds.size.width - 1 : 1;
    CGFloat y = self.upward ? self.bounds.size.height - 1 : 1;
    CGFloat sx = self.leftward ? -1 : 1, sy = self.upward ? -1 : 1;
    NSBezierPath *arrow = [NSBezierPath bezierPath];
    [arrow moveToPoint:NSMakePoint(x, y)];
    [arrow lineToPoint:NSMakePoint(x + sx * 17, y + sy * 10)];
    [arrow lineToPoint:NSMakePoint(x + sx * 10, y + sy * 11)];
    [arrow lineToPoint:NSMakePoint(x + sx * 7, y + sy * 18)];
    [arrow closePath];
    [self.tint setFill];
    [arrow fill];
    [NSColor.whiteColor setStroke];
    [arrow stroke];
    if (!self.caption.length) return;
    NSMutableParagraphStyle *style = [[NSMutableParagraphStyle alloc] init];
    style.lineBreakMode = NSLineBreakByTruncatingTail;
    NSDictionary *attributes = @{
        NSFontAttributeName: [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold],
        NSForegroundColorAttributeName: NSColor.whiteColor,
        NSParagraphStyleAttributeName: style,
    };
    NSSize text = [self.caption sizeWithAttributes:attributes];
    CGFloat width = MIN(self.bounds.size.width - 20, ceil(text.width) + 16);
    CGFloat left = self.leftward ? self.bounds.size.width - 16 - width : 16;
    NSRect label = NSMakeRect(left, self.upward ? 3 : 15, width, 26);
    [[NSBezierPath bezierPathWithRoundedRect:label xRadius:6 yRadius:6] fill];
    [self.caption drawInRect:NSInsetRect(label, 8, floor((26 - text.height) / 2)) withAttributes:attributes];
}
@end

static SoftConnectPointerPanel *panels[SOFT_CONNECT_POINTER_LIMIT];
static NSTimer *watchdog;
static NSTimeInterval lastUpdate;

static SoftConnectPointerPanel *make_panel(NSRect frame) {
    SoftConnectPointerPanel *panel = [[SoftConnectPointerPanel alloc]
        initWithContentRect:frame
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.releasedWhenClosed = NO;
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.hasShadow = NO;
    panel.ignoresMouseEvents = YES;
    panel.hidesOnDeactivate = NO;
    panel.excludedFromWindowsMenu = YES;
    panel.level = NSStatusWindowLevel;
    panel.animationBehavior = NSWindowAnimationBehaviorNone;
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
        NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorIgnoresCycle |
        NSWindowCollectionBehaviorStationary;
    // Best effort only. Modern ScreenCaptureKit may include shared panels.
    panel.sharingType = NSWindowSharingNone;
    panel.contentView = [[SoftConnectPointerView alloc] initWithFrame:NSMakeRect(0, 0, frame.size.width, frame.size.height)];
    return panel;
}

static void remove_from(size_t first) {
    for (size_t i = first; i < SOFT_CONNECT_POINTER_LIMIT; i++) {
        if (panels[i]) {
            [panels[i] close];
            panels[i] = nil;
        }
    }
}

void soft_connect_pointers_clear(void) {
    [watchdog invalidate];
    watchdog = nil;
    remove_from(0);
}

int32_t soft_connect_pointers_render(uint32_t width, uint32_t height,
                                    const SoftConnectPointer *points, size_t count) {
    @autoreleasepool {
        uint32_t displays = 0;
        NSArray<NSScreen *> *screens = NSScreen.screens;
        if (count > SOFT_CONNECT_POINTER_LIMIT || screens.count != 1 ||
            CGGetOnlineDisplayList(0, NULL, &displays) != kCGErrorSuccess || displays != 1) return 0;
        NSRect bounds = screens.firstObject.frame;
        if (!soft_connect_same_aspect(width, height, bounds.size.width, bounds.size.height)) return 0;
        if (!count) {
            soft_connect_pointers_clear();
            return 1;
        }
        remove_from(count);
        lastUpdate = NSProcessInfo.processInfo.systemUptime;
        if (!watchdog) {
            watchdog = [NSTimer timerWithTimeInterval:0.25 repeats:YES block:^(NSTimer *timer) {
                if (timer == watchdog && NSProcessInfo.processInfo.systemUptime - lastUpdate >= 2.4) {
                    soft_connect_pointers_clear();
                }
            }];
            [NSRunLoop.mainRunLoop addTimer:watchdog forMode:NSRunLoopCommonModes];
        }
        for (size_t i = 0; i < count; i++) {
            SoftConnectPointer point = points[i];
            CGFloat x = NSMinX(bounds) + point.x * (bounds.size.width - 1);
            CGFloat y = NSMaxY(bounds) - point.y * (bounds.size.height - 1);
            BOOL leftward = x + 256 > NSMaxX(bounds);
            BOOL upward = y - 44 < NSMinY(bounds);
            NSRect frame = NSMakeRect(x - (leftward ? 255 : 1), y - (upward ? 1 : 43), 256, 44);
            if (!panels[i]) panels[i] = make_panel(frame);
            SoftConnectPointerPanel *panel = panels[i];
            if (!panel) return 0;
            SoftConnectPointerView *view = (SoftConnectPointerView *)panel.contentView;
            view.leftward = leftward;
            view.upward = upward;
            size_t length = 0;
            while (length < 128 && point.label[length]) length++;
            view.caption = [NSString stringWithCharacters:point.label length:length];
            view.tint = [NSColor colorWithSRGBRed:((point.color >> 16) & 255) / 255.0
                green:((point.color >> 8) & 255) / 255.0 blue:(point.color & 255) / 255.0 alpha:1];
            [panel setFrame:frame display:NO];
            [view setNeedsDisplay:YES];
            if (!panel.visible) [panel orderFrontRegardless];
        }
        return 1;
    }
}
