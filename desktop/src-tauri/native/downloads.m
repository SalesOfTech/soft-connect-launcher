#import <AppKit/AppKit.h>
#import <CoreServices/CoreServices.h>
#include <stdint.h>

// Only invoked on the AppKit main thread. A nil suggestion selects a folder.
int32_t connect_pick_download(void *owner, const uint16_t *suggestion, uint16_t *out, uint32_t capacity) {
    if (![NSThread isMainThread] || !out || !capacity) return -1;
    @autoreleasepool {
        NSSavePanel *panel;
        if (suggestion) {
            panel = [NSSavePanel savePanel];
            NSUInteger count = 0;
            while (suggestion[count]) count++;
            panel.nameFieldStringValue = [NSString stringWithCharacters:suggestion length:count];
            panel.extensionHidden = NO;
            panel.canSelectHiddenExtension = NO;
        } else {
            NSOpenPanel *folder = [NSOpenPanel openPanel];
            folder.canChooseDirectories = YES;
            folder.canChooseFiles = NO;
            folder.allowsMultipleSelection = NO;
            panel = folder;
        }
        panel.canCreateDirectories = YES;
        if ([panel runModal] != NSModalResponseOK) return 0;
        if (!panel.URL.isFileURL) return -1;
        NSString *path = panel.URL.path;
        if (!path.length || path.length >= capacity) return -1;
        [path getCharacters:out range:NSMakeRange(0, path.length)];
        out[path.length] = 0;
        return 1;
    }
}

int32_t connect_mark_download(const char *path) {
    @autoreleasepool {
        NSString *name = [NSString stringWithUTF8String:path];
        if (!name) return 0;
        NSURL *url = [NSURL fileURLWithPath:name isDirectory:NO];
        NSDictionary *properties = @{
            (__bridge NSString *)kLSQuarantineTypeKey: (__bridge NSString *)kLSQuarantineTypeOtherDownload,
        };
        return [url setResourceValue:properties forKey:NSURLQuarantinePropertiesKey error:NULL] ? 1 : 0;
    }
}
