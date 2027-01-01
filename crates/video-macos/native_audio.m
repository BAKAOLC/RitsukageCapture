#import <AVFoundation/AVFoundation.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <AudioToolbox/AudioToolbox.h>
#include "rg_error.h"
#include <string.h>

const char *ritsukage_macos_audio_last_error(const char **code) { return lastError(code); }

static NSArray<AVCaptureDevice *> *microphones(void) {
    NSArray<AVCaptureDeviceType> *types;
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 140000
    if (@available(macOS 14.0, *)) {
        types = @[AVCaptureDeviceTypeMicrophone, AVCaptureDeviceTypeExternal];
    } else
#endif
    {
        types = @[AVCaptureDeviceTypeBuiltInMicrophone, AVCaptureDeviceTypeExternalUnknown];
    }
    return [AVCaptureDeviceDiscoverySession discoverySessionWithDeviceTypes:types mediaType:AVMediaTypeAudio
        position:AVCaptureDevicePositionUnspecified].devices;
}

void ritsukage_macos_audio_devices(int system, void *context,
                                   void (*callback)(void *, const char *, const char *)) {
    @autoreleasepool {
        if (system) {
            if (@available(macOS 13.0, *)) callback(context, "system", NULL);
        } else {
            for (AVCaptureDevice *device in microphones())
                callback(context, device.uniqueID.UTF8String, device.localizedName.UTF8String);
        }
    }
}

enum { Rate = 48000, Capacity = Rate * 2 };

static int64_t frames(CMTime time) {
    return CMTimeConvertScale(time, Rate, kCMTimeRoundingMethod_RoundHalfAwayFromZero).value;
}

// Map each microphone sample onto the host clock used by ScreenCaptureKit.
// Store only two seconds of stereo audio. Missing packets are silence.
@interface RGAudio : NSObject <AVCaptureAudioDataOutputSampleBufferDelegate, SCStreamOutput, SCStreamDelegate> {
@public
    AVCaptureSession *session;
    AVCaptureAudioDataOutput *microphone;
    SCStream *stream;
    dispatch_queue_t queue;
    NSLock *lock;
    NSString *failure;
    const char *failureCode;
    int64_t origin, last;
    float samples[Capacity][2];
}
@end

@implementation RGAudio
- (instancetype)init {
    self = [super init];
    if (self) {
        queue = dispatch_queue_create("RitsukageCapture.Audio", DISPATCH_QUEUE_SERIAL);
        lock = [NSLock new];
    }
    return self;
}

- (void)report:(NSString *)message code:(const char *)code {
    [lock lock];
    failure = message;
    failureCode = message ? NULL : code;
    [lock unlock];
}

- (void)receive:(CMSampleBufferRef)sample {
    if (!CMSampleBufferDataIsReady(sample)) return;
    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sample);
    if (session) {
        CMClockRef clock = session.synchronizationClock;
        if (clock) pts = CMSyncConvertTime(pts, clock, CMClockGetHostTimeClock());
    }
    const AudioStreamBasicDescription *format = CMAudioFormatDescriptionGetStreamBasicDescription(
        CMSampleBufferGetFormatDescription(sample));
    if (!CMTIME_IS_NUMERIC(pts) || !format || format->mFormatID != kAudioFormatLinearPCM ||
        !(format->mFormatFlags & kAudioFormatFlagIsFloat) || format->mBitsPerChannel != 32 ||
        format->mChannelsPerFrame != 2 || format->mSampleRate != Rate) {
        [self report:nil code:"capture_stereo_pcm_unavailable"];
        return;
    }
    struct { UInt32 count; AudioBuffer channels[2]; } buffers = {0};
    CMBlockBufferRef block = NULL;
    OSStatus status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample, NULL, (AudioBufferList *)&buffers, sizeof(buffers), NULL, NULL, 0, &block);
    if (status != noErr) {
        [self report:nil code:"captured_audio_read_failed"];
        return;
    }
    int64_t count = CMSampleBufferGetNumSamples(sample);
    int64_t start = frames(pts);
    const float *left = buffers.channels[0].mData;
    int step = buffers.count == 2 ? 1 : 2;
    const float *right = buffers.count == 2 ? buffers.channels[1].mData : left + 1;
    [lock lock];
    int64_t first = MAX(MAX(start, origin), last);
    int64_t end = start + count;
    if (first < end) {
        for (int64_t t = MAX(last, first - Capacity); t < first; ++t)
            samples[t % Capacity][0] = samples[t % Capacity][1] = 0;
        for (int64_t t = first; t < end; ++t) {
            samples[t % Capacity][0] = left[(t - start) * step];
            samples[t % Capacity][1] = right[(t - start) * step];
        }
        last = end;
    }
    [lock unlock];
    CFRelease(block);
}

- (void)captureOutput:(AVCaptureOutput *)output didOutputSampleBuffer:(CMSampleBufferRef)sample
       fromConnection:(AVCaptureConnection *)connection {
    [self receive:sample];
}
- (void)stream:(SCStream *)sender didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    if (@available(macOS 13.0, *)) {
        if (type == SCStreamOutputTypeAudio) [self receive:sample];
    }
}
- (void)stream:(SCStream *)sender didStopWithError:(NSError *)error {
    [self report:error.localizedDescription code:"audio_source_disconnected"];
}
- (void)captureFailed:(NSNotification *)notification {
    NSError *error = notification.userInfo[AVCaptureSessionErrorKey];
    [self report:error.localizedDescription code:"audio_source_disconnected"];
}

- (BOOL)openMicrophone:(NSString *)deviceID {
    if (![[NSBundle mainBundle] objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"])
        return failCode("microphone_usage_description_required");
    AVAuthorizationStatus permission = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    if (permission == AVAuthorizationStatusNotDetermined) {
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        __block BOOL granted = NO;
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed) {
            granted = allowed;
            dispatch_semaphore_signal(done);
        }];
        if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC)))
            return failCode("microphone_permission_timeout");
        permission = granted ? AVAuthorizationStatusAuthorized : AVAuthorizationStatusDenied;
    }
    if (permission != AVAuthorizationStatusAuthorized) return failCode("microphone_permission_denied");
    AVCaptureDevice *device = deviceID.length ? [AVCaptureDevice deviceWithUniqueID:deviceID] :
        [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeAudio];
    if (!device || ![device hasMediaType:AVMediaTypeAudio]) return failCode("microphone_unavailable");
    NSError *error = nil;
    AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&error];
    if (!input) return fail(error.localizedDescription);
    session = [AVCaptureSession new];
    microphone = [AVCaptureAudioDataOutput new];
    microphone.audioSettings = @{
        AVFormatIDKey: @(kAudioFormatLinearPCM), AVNumberOfChannelsKey: @2, AVSampleRateKey: @(Rate),
        AVLinearPCMBitDepthKey: @32, AVLinearPCMIsFloatKey: @YES,
        AVLinearPCMIsBigEndianKey: @NO, AVLinearPCMIsNonInterleaved: @NO,
    };
    if (![session canAddInput:input]) return failCode("microphone_input_failed");
    [session addInput:input];
    if (![session canAddOutput:microphone]) return failCode("microphone_output_failed");
    [session addOutput:microphone];
    [microphone setSampleBufferDelegate:self queue:queue];
    [[NSNotificationCenter defaultCenter] addObserver:self selector:@selector(captureFailed:)
        name:AVCaptureSessionRuntimeErrorNotification object:session];
    [session startRunning];
    if (!session.running) return failCode("microphone_start_failed");
    return YES;
}

- (BOOL)openSystem:(NSString *)deviceID API_AVAILABLE(macos(13.0)) {
    if (deviceID.length && ![deviceID isEqualToString:@"system"])
        return failCode("system_audio_device_unavailable");
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block SCDisplay *display = nil;
    __block NSError *error = nil;
    [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *err) {
        display = content.displays.firstObject;
        error = err;
        dispatch_semaphore_signal(done);
    }];
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC)))
        return failCode("screen_recording_permission_timeout");
    if (!display) {
        NSString *message = error.localizedDescription;
        return message ? fail(message) : failCode("system_audio_no_screen");
    }
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:@[]];
    SCStreamConfiguration *config = [SCStreamConfiguration new];
    config.width = 2;
    config.height = 2;
    config.minimumFrameInterval = CMTimeMake(1, 1);
    config.capturesAudio = YES;
    config.sampleRate = Rate;
    config.channelCount = 2;
    stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:self];
    NSError *outputError = nil;
    if (![stream addStreamOutput:self type:SCStreamOutputTypeAudio sampleHandlerQueue:queue error:&outputError])
        return fail(outputError.localizedDescription);
    [stream startCaptureWithCompletionHandler:^(NSError *err) {
        error = err;
        dispatch_semaphore_signal(done);
    }];
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC)))
        return failCode("system_audio_start_timeout");
    return error ? fail(error.localizedDescription) : YES;
}

- (void)close {
    [[NSNotificationCenter defaultCenter] removeObserver:self];
    [microphone setSampleBufferDelegate:nil queue:NULL];
    [session stopRunning];
    if (@available(macOS 13.0, *)) {
        if (stream) {
            [stream removeStreamOutput:self type:SCStreamOutputTypeAudio error:NULL];
            [stream stopCaptureWithCompletionHandler:nil];
            stream = nil;
        }
    }
}
@end

static void reset(RGAudio *audio) {
    [audio->lock lock];
    audio->origin = audio->last = frames(CMClockGetTime(CMClockGetHostTimeClock()));
    [audio->lock unlock];
}

void *ritsukage_macos_audio_open(int system, const char *device) {
    @autoreleasepool {
        RGAudio *audio = [RGAudio new];
        NSString *deviceID = [NSString stringWithUTF8String:device];
        BOOL ok;
        if (system) {
            if (@available(macOS 13.0, *)) ok = [audio openSystem:deviceID];
            else ok = failCode("system_audio_requires_macos_13");
        } else {
            ok = [audio openMicrophone:deviceID];
        }
        if (!ok) {
            [audio close];
            return NULL;
        }
        reset(audio);
        return (__bridge_retained void *)audio;
    }
}

void ritsukage_macos_audio_reset(void *handle) {
    reset((__bridge RGAudio *)handle);
}

int ritsukage_macos_audio_read(void *handle, uint64_t timestamp, float *output, size_t count) {
    @autoreleasepool {
        RGAudio *audio = (__bridge RGAudio *)handle;
        int64_t start = audio->origin + frames(CMTimeMake((int64_t)timestamp, 1000000000));
        memset(output, 0, count * sizeof(float));
        [audio->lock lock];
        NSString *error = audio->failure;
        const char *code = audio->failureCode;
        int64_t first = MAX(start, audio->last - Capacity);
        int64_t end = MIN(start + (int64_t)(count / 2), audio->last);
        for (int64_t t = first; t < end; ++t)
            memcpy(output + (t - start) * 2, audio->samples[t % Capacity], 2 * sizeof(float));
        [audio->lock unlock];
        if (code) return failCode(code);
        return error ? fail(error) : 1;
    }
}

void ritsukage_macos_audio_close(void *handle) {
    @autoreleasepool {
        RGAudio *audio = (__bridge_transfer RGAudio *)handle;
        [audio close];
    }
}
