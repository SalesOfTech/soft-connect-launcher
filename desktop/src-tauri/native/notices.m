#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#import <UserNotifications/UserNotifications.h>
#import <dispatch/dispatch.h>
#include <stdbool.h>
#include <stdint.h>

// Only the notice window is reordered. Showing or activating the application
// here could also bring its hidden workspace back to the front.
void connect_reveal_banner(void *raw) {
    if (!raw || !NSThread.isMainThread) return;
    NSWindow *banner = (__bridge NSWindow *)raw;
    banner.animationBehavior = NSWindowAnimationBehaviorNone;
    [banner orderFrontRegardless];
}

// Tao temporarily adds a native title bar when entering a Space. On some
// versions of AppKit removing it on exit leaves the window one title bar
// shorter. Capture the borderless frame before Tao starts the transition.
void connect_remember_frame(void *raw) {
    if (!raw || !NSThread.isMainThread) return;
    NSWindow *window = (__bridge NSWindow *)raw;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    // Only the main workspace can enter full screen. Replace an outstanding
    // observer if a previous attempt to enter the Space failed.
    static id restore = nil;
    if (restore) [center removeObserver:restore];
    restore = nil;
    if (!window.screen || (window.styleMask & (NSWindowStyleMaskTitled | NSWindowStyleMaskFullScreen))) return;
    NSRect frame = window.frame;
    NSRect display = window.screen.frame;
    NSNumber *screenID = window.screen.deviceDescription[@"NSScreenNumber"];
    restore = [center addObserverForName:NSWindowDidExitFullScreenNotification
                                 object:window queue:nil usingBlock:^(NSNotification *note) {
        [center removeObserver:restore];
        restore = nil;
        NSWindow *main = note.object;
        // Give the delegate a chance to restore the borderless style first.
        dispatch_async(dispatch_get_main_queue(), ^{
            if (restore || (main.styleMask & (NSWindowStyleMaskFullScreen | NSWindowStyleMaskTitled))) return;
            if (![screenID isEqual:main.screen.deviceDescription[@"NSScreenNumber"]] ||
                !NSEqualRects(display, main.screen.frame)) return;
            NSRect actual = main.frame;
            if (NSWidth(actual) == NSWidth(frame) && NSHeight(actual) < NSHeight(frame)) {
                [main setFrame:frame display:YES animate:NO];
            }
        });
    }];
}

// Used by the native window smoke test. Arm before toggling the window and
// complete on the next main queue turn, after AppKit has notified its delegate.
bool connect_watch_fullscreen(void *raw, bool entering, void (*finished)(void)) {
    if (!raw || !NSThread.isMainThread) return false;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    NSNotificationName name = entering ? NSWindowDidEnterFullScreenNotification
                                       : NSWindowDidExitFullScreenNotification;
    __block id observer = nil;
    observer = [center addObserverForName:name object:(__bridge NSWindow *)raw
                                    queue:nil usingBlock:^(NSNotification *note) {
        [center removeObserver:observer];
        observer = nil;
        dispatch_async(dispatch_get_main_queue(), ^{ finished(); });
    }];
    return observer != nil;
}

// Copy the short PCM buffer before the caller returns. Never alter device volume.
void connect_play_tone(const uint8_t *bytes, size_t count) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:bytes length:count];
        dispatch_async(dispatch_get_main_queue(), ^{
            static NSSound *current;
            current = [[NSSound alloc] initWithData:data];
            [current play];
        });
    }
}

// UNUserNotificationCenter holds its delegate weakly. Keep it alive for this
// process only. No deep links, message contents or credentials in userInfo.
typedef void (*ConnectActivate)(uint64_t);
typedef void (*ConnectCallAction)(uint64_t, bool);

static NSString *const callCategory = @"connect.incoming";
static NSString *const acceptAction = @"connect.accept";
static NSString *const declineAction = @"connect.decline";

@interface ConnectNoticeDelegate : NSObject <UNUserNotificationCenterDelegate>
@property(nonatomic, assign) ConnectActivate activate;
@property(nonatomic, assign) ConnectCallAction callAction;
@property(nonatomic, copy) NSString *callID; // guarded by @synchronized(owner)
@property(nonatomic, assign) NSTimeInterval callDeadline;
@property(nonatomic, copy) NSArray<NSString *> *callLabels;
@end

static ConnectNoticeDelegate *owner;

static NSString *noticeID(uint64_t key, bool call) {
    return [NSString stringWithFormat:@"connect.%@.%016llx", call ? @"call" : @"notice",
                                      (unsigned long long)key];
}

static void removeNotice(NSString *identifier) {
    if (!identifier) return;
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    [center removePendingNotificationRequestsWithIdentifiers:@[identifier]];
    [center removeDeliveredNotificationsWithIdentifiers:@[identifier]];
}

@implementation ConnectNoticeDelegate

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notice
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))done {
    UNNotificationPresentationOptions options = UNNotificationPresentationOptionBanner |
                                                 UNNotificationPresentationOptionList;
    if (notice.request.content.sound) options |= UNNotificationPresentationOptionSound;
    done(options);
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
didReceiveNotificationResponse:(UNNotificationResponse *)response
         withCompletionHandler:(void (^)(void))done {
    UNNotificationRequest *request = response.notification.request;
    NSNumber *number = request.content.userInfo[@"key"];
    if ([number isKindOfClass:NSNumber.class]) {
        uint64_t key = number.unsignedLongLongValue;
        BOOL open = [response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier];
        BOOL accept = [response.actionIdentifier isEqualToString:acceptAction];
        BOOL decline = [response.actionIdentifier isEqualToString:declineAction];
        if (open && [request.identifier isEqualToString:noticeID(key, false)]) {
            ConnectActivate callback = self.activate;
            if (callback) dispatch_async(dispatch_get_main_queue(), ^{ callback(key); });
        } else if ((open || accept || decline) &&
                   [request.content.categoryIdentifier isEqualToString:callCategory] &&
                   [request.identifier isEqualToString:noticeID(key, true)]) {
            dispatch_async(dispatch_get_main_queue(), ^{
                @synchronized (self) {
                    if (![self.callID isEqualToString:request.identifier] ||
                        NSDate.timeIntervalSinceReferenceDate >= self.callDeadline) return;
                    removeNotice(self.callID);
                    self.callID = nil;
                }
                if (open) {
                    ConnectActivate callback = self.activate;
                    if (callback) callback(key);
                } else {
                    ConnectCallAction callback = self.callAction;
                    if (callback) callback(key, accept);
                }
            });
        }
    }
    done();
}

@end

void connect_notices_init(ConnectActivate callback, ConnectCallAction action) {
    @autoreleasepool {
        if (![NSBundle.mainBundle.bundleIdentifier isEqualToString:@"tech.salesof.connect"]) return;
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            owner = [ConnectNoticeDelegate new];
            owner.activate = callback;
            owner.callAction = action;
            UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
            center.delegate = owner;
            // Do not request permission on launch. Only remove old call banners.
            NSDate *started = [NSDate date];
            [center getDeliveredNotificationsWithCompletionHandler:^(NSArray<UNNotification *> *items) {
                for (UNNotification *item in items) {
                    if ([item.request.identifier hasPrefix:@"connect.call."] &&
                        [item.date compare:started] == NSOrderedAscending) {
                        removeNotice(item.request.identifier);
                    }
                }
            }];
        });
    }
}

// These synchronous bridges only run on blocking workers. Never wait for a
// permission prompt or a delegate callback on the application's main thread.
bool connect_notices_permission(bool request) {
    @autoreleasepool {
        if (!owner || NSThread.isMainThread) return false;
        UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        __block BOOL allowed = NO;
        [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
            if (request && settings.authorizationStatus == UNAuthorizationStatusNotDetermined) {
                dispatch_async(dispatch_get_main_queue(), ^{
                    [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert | UNAuthorizationOptionSound
                                         completionHandler:^(BOOL granted, NSError *error) {
                        allowed = granted && !error;
                        dispatch_semaphore_signal(done);
                    }];
                });
            } else {
                allowed = settings.authorizationStatus == UNAuthorizationStatusAuthorized &&
                          settings.alertSetting == UNNotificationSettingEnabled;
                dispatch_semaphore_signal(done);
            }
        }];
        int64_t seconds = request ? 60 : 3;
        return dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, seconds * NSEC_PER_SEC)) == 0 && allowed;
    }
}

void connect_notices_clear_call(void) {
    @autoreleasepool {
        if (!owner) return;
        @synchronized (owner) {
            removeNotice(owner.callID);
            owner.callID = nil;
        }
    }
}

// Connect owns the app's single actionable category. The localized labels
// become available with the first call and may change with the profile language.
static void registerCallCategory(UNUserNotificationCenter *center, NSString *accept, NSString *decline) {
    NSArray<NSString *> *labels = @[accept, decline];
    if ([owner.callLabels isEqualToArray:labels]) return;
    UNNotificationAction *answer =
        [UNNotificationAction actionWithIdentifier:acceptAction title:accept
                                           options:UNNotificationActionOptionForeground |
                                                   UNNotificationActionOptionAuthenticationRequired];
    UNNotificationAction *reject =
        [UNNotificationAction actionWithIdentifier:declineAction title:decline
                                           options:UNNotificationActionOptionAuthenticationRequired];
    UNNotificationCategory *incoming =
        [UNNotificationCategory categoryWithIdentifier:callCategory actions:@[answer, reject]
                                     intentIdentifiers:@[] options:UNNotificationCategoryOptionNone];
    [center setNotificationCategories:[NSSet setWithObject:incoming]];
    owner.callLabels = labels;
}

bool connect_notices_show(uint64_t key, bool call, const char *title, const char *body,
                          const char *acceptLabel, const char *declineLabel) {
    @autoreleasepool {
        if (!owner || NSThread.isMainThread || !title || !body) return false;
        NSString *heading = [NSString stringWithUTF8String:title];
        NSString *text = [NSString stringWithUTF8String:body];
        if (!heading.length || !text.length) return false;
        NSString *identifier = noticeID(key, call);
        UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
        if (call) {
            if (!acceptLabel || !declineLabel) return false;
            NSString *accept = [NSString stringWithUTF8String:acceptLabel];
            NSString *decline = [NSString stringWithUTF8String:declineLabel];
            if (!accept.length || !decline.length) return false;
            @synchronized (owner) {
                registerCallCategory(center, accept, decline);
                removeNotice(owner.callID);
                owner.callID = identifier;
                owner.callDeadline = NSDate.timeIntervalSinceReferenceDate + 60;
            }
        }
        if (!connect_notices_permission(false)) {
            @synchronized (owner) {
                if ([owner.callID isEqualToString:identifier]) owner.callID = nil;
            }
            return false;
        }

        UNMutableNotificationContent *content = [UNMutableNotificationContent new];
        content.title = heading;
        content.body = text;
        content.userInfo = @{@"key": @(key)};
        // The Connect client already plays the incoming ringtone.
        if (call) content.categoryIdentifier = callCategory;
        else content.sound = UNNotificationSound.defaultSound;
        UNNotificationRequest *notice = [UNNotificationRequest requestWithIdentifier:identifier
                                                                           content:content trigger:nil];
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        __block BOOL abandoned = NO;
        __block BOOL accepted = NO;
        @synchronized (owner) {
            if (call && ![owner.callID isEqualToString:identifier]) return false;
            [center addNotificationRequest:notice withCompletionHandler:^(NSError *error) {
                @synchronized (owner) {
                    accepted = !error && !abandoned && (!call || [owner.callID isEqualToString:identifier]);
                    if (!accepted) {
                        removeNotice(identifier);
                        if ([owner.callID isEqualToString:identifier]) owner.callID = nil;
                    }
                }
                dispatch_semaphore_signal(done);
            }];
        }

        if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC))) {
            @synchronized (owner) {
                abandoned = YES;
                removeNotice(identifier);
                if ([owner.callID isEqualToString:identifier]) owner.callID = nil;
            }
            return false;
        }
        if (accepted && call) {
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 60 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
                @synchronized (owner) {
                    if ([owner.callID isEqualToString:identifier]) {
                        removeNotice(identifier);
                        owner.callID = nil;
                    }
                }
            });
        }
        return accepted;
    }
}
