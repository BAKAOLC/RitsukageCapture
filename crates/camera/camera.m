#import <AVFoundation/AVFoundation.h>
#import <CoreVideo/CoreVideo.h>
#include <stdio.h>

typedef void (*CameraVisitor)(void *, const char *, const char *);
typedef void (*CameraFrame)(const void *, const uint8_t *, size_t, uint32_t, uint32_t, int32_t);

void rc_camera_list(void *context, CameraVisitor visit) {
    @autoreleasepool {
        NSMutableArray *types = [NSMutableArray arrayWithObject:AVCaptureDeviceTypeBuiltInWideAngleCamera];
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 140000
        if (@available(macOS 14.0, *)) {
            [types addObject:AVCaptureDeviceTypeExternal];
            [types addObject:AVCaptureDeviceTypeContinuityCamera];
        } else
#endif
        {
            [types addObject:AVCaptureDeviceTypeExternalUnknown];
        }
        AVCaptureDeviceDiscoverySession *discovery =
            [AVCaptureDeviceDiscoverySession discoverySessionWithDeviceTypes:types
                mediaType:AVMediaTypeVideo position:AVCaptureDevicePositionUnspecified];
        for (AVCaptureDevice *camera in discovery.devices) {
            visit(context, camera.uniqueID.UTF8String, camera.localizedName.UTF8String);
        }
    }
}

@interface RCCamera : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate>
@property(nonatomic, strong) AVCaptureSession *session;
@property(nonatomic, strong) AVCaptureVideoDataOutput *output;
@property(nonatomic, strong) dispatch_queue_t queue;
@property(nonatomic) CameraFrame frame;
@property(nonatomic) const void *context;
@end

@implementation RCCamera
- (void)captureOutput:(AVCaptureOutput *)output
  didOutputSampleBuffer:(CMSampleBufferRef)sample
  fromConnection:(AVCaptureConnection *)connection {
    CVPixelBufferRef image = CMSampleBufferGetImageBuffer(sample);
    if (!image || CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess)
        return;
    self.frame(self.context, CVPixelBufferGetBaseAddress(image), CVPixelBufferGetDataSize(image),
        (uint32_t)CVPixelBufferGetWidth(image), (uint32_t)CVPixelBufferGetHeight(image),
        (int32_t)CVPixelBufferGetBytesPerRow(image));
    CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
}
- (void)stop {
    [self.output setSampleBufferDelegate:nil queue:NULL];
    [self.session stopRunning];
    // No callback may retain the borrowed Rust context after this point.
    dispatch_sync(self.queue, ^{});
}
@end

static void *failure(char *message, size_t capacity, NSString *reason) {
    snprintf(message, capacity, "%s", reason.UTF8String);
    return NULL;
}

void *rc_camera_open(const char *identifier, const void *context, CameraFrame frame,
                     char *message, size_t capacity) {
    @autoreleasepool {
        AVCaptureDevice *device = [AVCaptureDevice deviceWithUniqueID:
            [NSString stringWithUTF8String:identifier]];
        if (!device || ![device hasMediaType:AVMediaTypeVideo])
            return failure(message, capacity, @"camera.missing");

        if (@available(macOS 10.14, *)) {
            AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
            if (status == AVAuthorizationStatusNotDetermined) {
                if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSCameraUsageDescription"])
                    return failure(message, capacity, @"camera.usage-description");
                dispatch_semaphore_t response = dispatch_semaphore_create(0);
                __block BOOL granted = NO;
                [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL allowed) {
                    granted = allowed;
                    dispatch_semaphore_signal(response);
                }];
                if (dispatch_semaphore_wait(response, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC)))
                    return failure(message, capacity, @"camera.permission-timeout");
                status = granted ? AVAuthorizationStatusAuthorized : AVAuthorizationStatusDenied;
            }
            if (status != AVAuthorizationStatusAuthorized)
                return failure(message, capacity, @"camera.permission-denied");
        }

        NSError *error = nil;
        AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&error];
        if (!input)
            return failure(message, capacity, error.localizedDescription ?: @"camera.input-creation");
        RCCamera *camera = [RCCamera new];
        camera.session = [AVCaptureSession new];
        camera.output = [AVCaptureVideoDataOutput new];
        camera.output.alwaysDiscardsLateVideoFrames = YES;
        camera.output.videoSettings = @{
            (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA)
        };
        if (![camera.session canAddInput:input])
            return failure(message, capacity, @"camera.input");
        [camera.session addInput:input];
        if ([camera.session canSetSessionPreset:AVCaptureSessionPreset1280x720])
            camera.session.sessionPreset = AVCaptureSessionPreset1280x720;
        else if ([camera.session canSetSessionPreset:AVCaptureSessionPreset640x480])
            camera.session.sessionPreset = AVCaptureSessionPreset640x480;
        if (![camera.session canAddOutput:camera.output])
            return failure(message, capacity, @"camera.output");
        [camera.session addOutput:camera.output];
        camera.context = context;
        camera.frame = frame;
        camera.queue = dispatch_queue_create("ritsukage.camera", DISPATCH_QUEUE_SERIAL);
        [camera.output setSampleBufferDelegate:camera queue:camera.queue];
        [camera.session startRunning];
        if (!camera.session.running) {
            [camera stop];
            return failure(message, capacity, @"camera.start");
        }
        return (__bridge_retained void *)camera;
    }
}

void rc_camera_close(void *handle) {
    @autoreleasepool {
        RCCamera *camera = (__bridge_transfer RCCamera *)handle;
        [camera stop];
    }
}
