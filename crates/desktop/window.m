#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreGraphics/CoreGraphics.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <stdbool.h>
#include <math.h>

bool rg_screen_access(void) {
    return CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess();
}

bool rg_controls_access(bool prompt) {
    if (!prompt) return AXIsProcessTrusted();
    NSDictionary *options = @{ (__bridge NSString *)kAXTrustedCheckOptionPrompt: @YES };
    return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options);
}

typedef struct {
    int32_t x, y, width, height;
} RGControlBounds;

// Query the application beneath our frozen overlay, never the overlay itself.
size_t rg_controls_at(int32_t pid, float x, float y, RGControlBounds *out, size_t capacity) {
    @autoreleasepool {
        AXUIElementRef application = AXUIElementCreateApplication(pid);
        if (!application) return 0;
        AXUIElementSetMessagingTimeout(application, 0.15f);
        AXUIElementRef current = NULL;
        AXError result = AXUIElementCopyElementAtPosition(application, x, y, &current);
        CFRelease(application);
        if (result != kAXErrorSuccess || !current) return 0;
        NSArray *keys = @[(__bridge NSString *)kAXPositionAttribute,
                          (__bridge NSString *)kAXSizeAttribute,
                          (__bridge NSString *)kAXParentAttribute];
        CFAbsoluteTime deadline = CFAbsoluteTimeGetCurrent() + 0.2;
        size_t count = 0;
        for (size_t depth = 0; current && depth < capacity; ++depth) {
            pid_t target;
            if (CFAbsoluteTimeGetCurrent() >= deadline ||
                AXUIElementGetPid(current, &target) != kAXErrorSuccess || target != pid) break;
            AXUIElementSetMessagingTimeout(current, 0.15f);
            CFArrayRef values = NULL;
            if (AXUIElementCopyMultipleAttributeValues(current, (__bridge CFArrayRef)keys,
                    0, &values) != kAXErrorSuccess) break;
            AXValueRef position = (AXValueRef)CFArrayGetValueAtIndex(values, 0);
            AXValueRef size = (AXValueRef)CFArrayGetValueAtIndex(values, 1);
            CFTypeRef parent = CFArrayGetValueAtIndex(values, 2);
            CGRect rect;
            if (CFGetTypeID(position) == AXValueGetTypeID() &&
                CFGetTypeID(size) == AXValueGetTypeID() &&
                AXValueGetValue(position, kAXValueTypeCGPoint, &rect.origin) &&
                AXValueGetValue(size, kAXValueTypeCGSize, &rect.size) &&
                isfinite(rect.origin.x) && isfinite(rect.origin.y) &&
                isfinite(rect.size.width) && isfinite(rect.size.height) &&
                CGRectContainsPoint(rect, CGPointMake(x, y))) {
                out[count++] = (RGControlBounds){
                    (int32_t)floor(rect.origin.x), (int32_t)floor(rect.origin.y),
                    (int32_t)ceil(rect.size.width), (int32_t)ceil(rect.size.height)
                };
            }
            AXUIElementRef next = NULL;
            if (CFGetTypeID(parent) == AXUIElementGetTypeID() && !CFEqual(current, parent))
                next = (AXUIElementRef)CFRetain(parent);
            CFRelease(values);
            CFRelease(current);
            current = next;
        }
        if (current) CFRelease(current);
        return count;
    }
}

typedef struct {
    uint32_t identifier, pid;
    int32_t x, y;
    uint32_t width, height;
    const char *owner, *title;
    bool focused;
} RGWindowInfo;

// Keep the window-server order intact for hit testing. Reading each attribute
// from a separate server query can mix positions from different instants.
bool rg_window_catalog(void *context, void (*append)(void *, const RGWindowInfo *)) {
    @autoreleasepool {
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID));
        if (!windows) return false;
        pid_t active = NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
        bool focused = false;
        for (NSDictionary *row in windows) {
            NSNumber *layer = row[(__bridge NSString *)kCGWindowLayer];
            if (!layer || layer.intValue != 0) continue;
            NSNumber *identifier = row[(__bridge NSString *)kCGWindowNumber];
            NSNumber *pid = row[(__bridge NSString *)kCGWindowOwnerPID];
            NSDictionary *bounds = row[(__bridge NSString *)kCGWindowBounds];
            CGRect rect;
            if (!identifier || !pid || !bounds ||
                !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bounds, &rect) ||
                CGRectIsEmpty(rect)) continue;
            NSString *owner = row[(__bridge NSString *)kCGWindowOwnerName];
            NSString *title = row[(__bridge NSString *)kCGWindowName];
            RGWindowInfo info = {
                .identifier = identifier.unsignedIntValue, .pid = pid.unsignedIntValue,
                .x = (int32_t)floor(CGRectGetMinX(rect)), .y = (int32_t)floor(CGRectGetMinY(rect)),
                .width = (uint32_t)ceil(rect.size.width), .height = (uint32_t)ceil(rect.size.height),
                .owner = owner.UTF8String ?: "", .title = title.UTF8String ?: "",
                .focused = !focused && pid.intValue == active,
            };
            focused |= info.focused;
            append(context, &info);
        }
        return true;
    }
}

// ScreenCaptureKit's HDR screenshot preset is available on Apple silicon
// from macOS 15. The captured surface's bit depth is checked by xcap.
bool rg_hdr_supported(void) {
#if defined(__arm64__)
    if (@available(macOS 15.0, *)) return true;
#endif
    return false;
}

bool rg_finder_selection(void *context, void (*append)(void *, const char *)) {
    @autoreleasepool {
        NSString *script =
            @"set selectedPaths to {}\n"
             "if application \"Finder\" is running then\n"
             "  tell application \"Finder\"\n"
             "    if frontmost then\n"
             "      repeat with selectedItem in selection\n"
             "        set end of selectedPaths to POSIX path of (selectedItem as alias)\n"
             "      end repeat\n"
             "    end if\n"
             "  end tell\n"
             "end if\n"
             "return selectedPaths";
        NSAppleScript *reader = [[NSAppleScript alloc] initWithSource:script];
        NSAppleEventDescriptor *result = [reader executeAndReturnError:NULL];
        if (!result) return false;
        for (NSInteger i = 1; i <= result.numberOfItems; ++i) {
            NSString *path = [result descriptorAtIndex:i].stringValue;
            if (path.isAbsolutePath) append(context, path.fileSystemRepresentation);
        }
        return true;
    }
}

bool rg_pointer(int32_t *x, int32_t *y) {
    CGEventRef event = CGEventCreate(NULL);
    if (!event) return false;
    CGPoint p = CGEventGetLocation(event);
    CFRelease(event);
    *x = (int32_t)p.x;
    *y = (int32_t)p.y;
    return true;
}

API_AVAILABLE(macos(12.3))
@interface RGWindowOutput : NSObject <SCStreamOutput, SCStreamDelegate>
@property(nonatomic, strong) NSCondition *condition;
@property(nonatomic, strong) SCStream *stream;
@property(nonatomic) CVPixelBufferRef latest;
@property(nonatomic) int32_t terminalStatus;
- (void)markClosed:(NSError *)error;
@end

@implementation RGWindowOutput
- (void)markClosed:(NSError *)error {
    [_condition lock];
    _terminalStatus = [error.domain isEqualToString:SCStreamErrorDomain] &&
                      error.code == SCStreamErrorNoCaptureSource ? -2 : -1;
    [_condition broadcast];
    [_condition unlock];
}
- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    [self markClosed:error];
}
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen || !CMSampleBufferIsValid(sample)) return;
    CVPixelBufferRef buffer = CMSampleBufferGetImageBuffer(sample);
    if (!buffer || CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_32BGRA) return;
    [_condition lock];
    if (_latest) CVPixelBufferRelease(_latest);
    _latest = CVPixelBufferRetain(buffer);
    [_condition signal];
    [_condition unlock];
}
- (void)dealloc {
    if (_latest) CVPixelBufferRelease(_latest);
}
@end

void *rg_window_open(uint32_t identifier, uint32_t width, uint32_t height, uint32_t fps, bool cursor) {
    if (@available(macOS 12.3, *)) {
        @autoreleasepool {
            dispatch_semaphore_t ready = dispatch_semaphore_create(0);
            __block SCWindow *target = nil;
            [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *error) {
                for (SCWindow *window in (error ? nil : content.windows)) {
                    if (window.windowID == identifier) {
                        target = window;
                        break;
                    }
                }
                dispatch_semaphore_signal(ready);
            }];
            if (dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)) || !target)
                return NULL;
            SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:target];
            SCStreamConfiguration *config = [SCStreamConfiguration new];
            config.width = width;
            config.height = height;
            config.minimumFrameInterval = CMTimeMake(1, (int32_t)fps);
            config.showsCursor = cursor;
            config.pixelFormat = kCVPixelFormatType_32BGRA;
            config.queueDepth = 3;
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 140000
            if (@available(macOS 14.0, *)) config.ignoreShadowsSingleWindow = YES;
#endif
            RGWindowOutput *output = [RGWindowOutput new];
            output.condition = [NSCondition new];
            output.stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:output];
            dispatch_queue_t queue = dispatch_queue_create("local.ritsukagegif.window", DISPATCH_QUEUE_SERIAL);
            if (![output.stream addStreamOutput:output type:SCStreamOutputTypeScreen sampleHandlerQueue:queue error:NULL])
                return NULL;
            __weak RGWindowOutput *pending = output;
            [output.stream startCaptureWithCompletionHandler:^(NSError *error) {
                if (error) [pending markClosed:error];
            }];
            return (__bridge_retained void *)output;
        }
    }
    return NULL;
}

int32_t rg_window_read(void *handle, uint8_t *pixels, uint32_t x, uint32_t y,
                       uint32_t width, uint32_t height, double timeout) {
    if (@available(macOS 12.3, *)) {
        @autoreleasepool {
            RGWindowOutput *output = (__bridge RGWindowOutput *)handle;
            NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:timeout];
            [output.condition lock];
            while (!output.latest && !output.terminalStatus) {
                if (![output.condition waitUntilDate:deadline]) break;
            }
            CVPixelBufferRef frame = output.latest;
            output.latest = NULL;
            int32_t status = output.terminalStatus;
            [output.condition unlock];
            if (!frame) return status;
            if (x + width > CVPixelBufferGetWidth(frame) || y + height > CVPixelBufferGetHeight(frame) ||
                CVPixelBufferLockBaseAddress(frame, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
                CVPixelBufferRelease(frame);
                return -1;
            }
            size_t stride = CVPixelBufferGetBytesPerRow(frame);
            const uint8_t *base = CVPixelBufferGetBaseAddress(frame);
            for (uint32_t row = 0; row < height; ++row) {
                const uint8_t *src = base + stride * (y + row) + 4 * x;
                for (uint32_t col = 0; col < width; ++col, src += 4, pixels += 4) {
                    pixels[0] = src[2];
                    pixels[1] = src[1];
                    pixels[2] = src[0];
                    pixels[3] = src[3];
                }
            }
            CVPixelBufferUnlockBaseAddress(frame, kCVPixelBufferLock_ReadOnly);
            CVPixelBufferRelease(frame);
            return 1;
        }
    }
    return -1;
}

void rg_window_close(void *handle) {
    if (@available(macOS 12.3, *)) {
        @autoreleasepool {
            RGWindowOutput *output = (__bridge_transfer RGWindowOutput *)handle;
            [output.stream removeStreamOutput:output type:SCStreamOutputTypeScreen error:NULL];
            [output.stream stopCaptureWithCompletionHandler:nil];
            output.stream = nil;
        }
    }
}
