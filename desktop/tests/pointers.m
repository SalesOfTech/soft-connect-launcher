// Standalone AppKit smoke test. Use only our own panels, without screen
// recording, accessibility permissions, synthetic clicks or an app login.
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#include <math.h>
#include <stdio.h>
#include "../src-tauri/native/pointers.h"

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "Pointer check failed at line %d: %s\n", __LINE__, #expr); \
    return 1; \
} } while (0)

static NSArray<NSWindow *> *visiblePanels(void) {
    NSMutableArray<NSWindow *> *panels = [NSMutableArray array];
    for (NSWindow *window in NSApp.windows) {
        if ([window isKindOfClass:NSClassFromString(@"SoftConnectPointerPanel")] && window.visible)
            [panels addObject:window];
    }
    return panels;
}

static NSWindow *pointerAt(NSRect screen, SoftConnectPointer point) {
    // The incoming coordinates start at the upper left, AppKit starts at
    // the lower left. Check the tip even when the caption flips near edges.
    CGFloat x = NSMinX(screen) + point.x * (NSWidth(screen) - 1);
    CGFloat y = NSMaxY(screen) - point.y * (NSHeight(screen) - 1);
    for (NSWindow *panel in visiblePanels()) {
        NSRect frame = panel.frame;
        if (MIN(fabs(NSMinX(frame) - x), fabs(NSMaxX(frame) - x)) > 2 ||
            MIN(fabs(NSMinY(frame) - y), fabs(NSMaxY(frame) - y)) > 2) continue;
        NSView *view = panel.contentView;
        [view displayIfNeeded];
        if (!panel.ignoresMouseEvents || panel.canBecomeKeyWindow || panel.canBecomeMainWindow ||
            panel.keyWindow || panel.mainWindow || panel.level < NSFloatingWindowLevel ||
            !view || [view hitTest:NSMakePoint(NSMidX(view.bounds), NSMidY(view.bounds))]) return nil;
        return panel;
    }
    return nil;
}

static void pump(NSTimeInterval seconds) {
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]];
    [NSApp updateWindows];
}

static int exercise(NSRect screen) {
    uint32_t w = (uint32_t)NSWidth(screen), h = (uint32_t)NSHeight(screen);
    SoftConnectPointer points[] = {
        {0.25, 0.25, 0x167ada, {'A', 0}},
        {0.95, 0.95, 0x199c64, {'B', 0}},
    };
    CHECK(soft_connect_pointers_render(w, h, NULL, 0));
    CHECK(!soft_connect_pointers_render(w, h / 2, points, 1));
    CHECK(visiblePanels().count == 0);
    CHECK(soft_connect_pointers_render(w, h, points, 2));
    pump(0.1);
    CHECK(visiblePanels().count == 2);
    NSWindow *first = pointerAt(screen, points[0]);
    NSWindow *second = pointerAt(screen, points[1]);
    CHECK(first && second && first != second);

    points[0].x = points[0].y = 0.5;
    CHECK(soft_connect_pointers_render(w, h, points, 1));
    pump(0.3);
    CHECK(!second.visible && visiblePanels().count == 1);
    CHECK(pointerAt(screen, points[0]) == first);
    pump(3.0); // Let the production NSTimer expire without calling clear.
    CHECK(!first.visible && visiblePanels().count == 0);

    CHECK(soft_connect_pointers_render(w, h, points, 1));
    CHECK(visiblePanels().count == 1);
    CHECK(soft_connect_pointers_render(w, h, NULL, 0));
    CHECK(visiblePanels().count == 0);
    CHECK(soft_connect_pointers_render(w, h, points, 2));
    CHECK(visiblePanels().count == 2);
    soft_connect_pointers_clear();
    CHECK(visiblePanels().count == 0);
    puts("PASS AppKit pointers: positions, click-through, removal, expiry and clear");
    return 0;
}

int main(void) {
    @autoreleasepool {
        uint32_t displays = 0;
        if (CGGetOnlineDisplayList(0, NULL, &displays) != kCGErrorSuccess || displays != 1) {
            fputs("SKIP AppKit pointers: need one online display\n", stderr);
            return 77;
        }
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        if (NSScreen.screens.count != 1) {
            fputs("SKIP AppKit pointers: need one interactive screen\n", stderr);
            return 77;
        }
        int result = exercise(NSScreen.screens.firstObject.frame);
        soft_connect_pointers_clear();
        return result;
    }
}
