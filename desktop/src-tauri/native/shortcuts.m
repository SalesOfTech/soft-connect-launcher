#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <dispatch/dispatch.h>
#include <stdint.h>

int32_t connect_offer_update(const char *text, const char *later, const char *install) {
    @autoreleasepool {
        NSAlert *alert = [[NSAlert alloc] init];
        alert.messageText = @"SOFT.Connect";
        alert.informativeText = [NSString stringWithUTF8String:text];
        [alert addButtonWithTitle:[NSString stringWithUTF8String:later]];
        [alert addButtonWithTitle:[NSString stringWithUTF8String:install]];
        return [alert runModal] == NSAlertSecondButtonReturn;
    }
}

typedef void (*ConnectOpenSection)(uint32_t);

// The Dock may send actions without the original menu item. Use four distinct
// selectors instead of deriving an action from a sender, tag or localized title.
@interface ConnectDockActions : NSObject
@property(nonatomic, copy) NSArray<NSString *> *labels;
@property(nonatomic, assign) ConnectOpenSection openSection;
@end

@implementation ConnectDockActions
- (void)activate:(uint32_t)index {
    ConnectOpenSection callback = self.openSection;
    if (callback) dispatch_async(dispatch_get_main_queue(), ^{ callback(index); });
}
- (void)openChats:(id)sender { [self activate:0]; }
- (void)openVoice:(id)sender { [self activate:1]; }
- (void)openTickets:(id)sender { [self activate:2]; }
- (void)openTasks:(id)sender { [self activate:3]; }
@end

// NSMenuItem.target is weak. Only the main thread touches this owner.
static ConnectDockActions *owner;

static NSMenu *connectDockMenu(id delegate, SEL command, NSApplication *application) {
    if (!owner || delegate != application.delegate) return nil;
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@""];
    SEL actions[] = { @selector(openChats:), @selector(openVoice:),
                      @selector(openTickets:), @selector(openTasks:) };
    for (NSUInteger i = 0; i < 4; ++i) {
        NSMenuItem *item = [menu addItemWithTitle:owner.labels[i] action:actions[i] keyEquivalent:@""];
        item.target = owner;
    }
    return menu;
}

void connect_shortcuts_macos(const char *const labels[4], ConnectOpenSection callback) {
    if (![NSThread isMainThread] || !callback) return;
    @autoreleasepool {
        id<NSApplicationDelegate> delegate = NSApp.delegate;
        if (!delegate) return;
        NSMutableArray<NSString *> *titles = [NSMutableArray arrayWithCapacity:4];
        for (NSUInteger i = 0; i < 4; ++i) {
            NSString *title = [NSString stringWithUTF8String:labels[i]];
            if (!title.length) return;
            [titles addObject:title];
        }

        // Tao owns the application delegate and relies on its concrete class.
        // Add only AppKit's missing optional selector. Never swap the delegate,
        // alter the main menu or replace a future native Dock implementation.
        SEL selector = @selector(applicationDockMenu:);
        Class cls = object_getClass(delegate);
        if (!owner) {
            if (cls == NSObject.class || [delegate respondsToSelector:selector]) return;
            if (!class_addMethod(cls, selector, (IMP)connectDockMenu, "@@:@")) return;
            owner = [ConnectDockActions new];
        }
        owner.labels = titles;
        owner.openSection = callback;
    }
}
