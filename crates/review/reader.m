#import <AVFoundation/AVFoundation.h>
#import <AVFAudio/AVFAudio.h>
#import <AudioToolbox/AudioToolbox.h>
#include <math.h>
#include <stdatomic.h>

@interface RGReviewReader : NSObject
@property(strong) AVURLAsset *source;
@property(strong) AVAssetTrack *track;
@property(strong) AVAssetReader *reader;
@property(strong) AVAssetReaderTrackOutput *output;
@property BOOL audio;
@end

@implementation RGReviewReader
- (BOOL)seek:(uint64_t)ns {
    [self.reader cancelReading];
    NSError *error = nil;
    self.reader = [[AVAssetReader alloc] initWithAsset:self.source error:&error];
    if (!self.reader) return NO;
    NSDictionary *settings = self.audio ? @{
        AVFormatIDKey: @(kAudioFormatLinearPCM),
        AVLinearPCMIsFloatKey: @YES, AVLinearPCMBitDepthKey: @32,
        AVLinearPCMIsBigEndianKey: @NO, AVLinearPCMIsNonInterleaved: @NO,
        AVSampleRateKey: @48000, AVNumberOfChannelsKey: @2
    } : @{
        (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA)
    };
    self.output = [[AVAssetReaderTrackOutput alloc] initWithTrack:self.track outputSettings:settings];
    self.output.alwaysCopiesSampleData = NO;
    if (![self.reader canAddOutput:self.output]) return NO;
    [self.reader addOutput:self.output];
    if (ns) {
        CMTime start = CMTimeMake(ns, NSEC_PER_SEC);
        self.reader.timeRange = CMTimeRangeFromTimeToTime(start, self.source.duration);
    }
    return [self.reader startReading];
}
@end

static int64_t timestamp(CMTime time) {
    if (!CMTIME_IS_NUMERIC(time)) return 0;
    return CMTimeConvertScale(time, NSEC_PER_SEC, kCMTimeRoundingMethod_Default).value;
}

void rg_review_dimensions(const char *path, uint32_t *width, uint32_t *height) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
        AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:nil];
        AVAssetTrack *track = [asset tracksWithMediaType:AVMediaTypeVideo].firstObject;
        if (!track) return;
        CGRect bounds = {CGPointZero, track.naturalSize};
        CGSize size = CGRectApplyAffineTransform(bounds, track.preferredTransform).size;
        *width = (uint32_t)llround(size.width);
        *height = (uint32_t)llround(size.height);
    }
}

// index -1 selects the video stream, non-negative indices select audio.
void *rg_review_open(const char *path, int index, uint64_t ns, uint64_t *info) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
        RGReviewReader *handle = [RGReviewReader new];
        handle.source = [AVURLAsset URLAssetWithURL:url options:@{AVURLAssetPreferPreciseDurationAndTimingKey: @YES}];
        NSArray<AVAssetTrack *> *tracks = [handle.source tracksWithMediaType:AVMediaTypeAudio];
        if (index < 0) {
            handle.track = [handle.source tracksWithMediaType:AVMediaTypeVideo].firstObject;
            if (!handle.track) return NULL;
            CGSize size = handle.track.naturalSize;
            info[0] = llround(size.width);
            info[1] = llround(size.height);
            info[2] = llround(handle.track.nominalFrameRate);
            info[3] = MAX(timestamp(handle.source.duration), 0) / 1000000;
            info[4] = tracks.count;
        } else {
            if ((NSUInteger)index >= tracks.count) return NULL;
            handle.audio = YES;
            handle.track = tracks[index];
        }
        if (![handle seek:ns]) return NULL;
        return (__bridge_retained void *)handle;
    }
}

int rg_review_seek(void *ctx, uint64_t ns) {
    @autoreleasepool {return [(__bridge RGReviewReader *)ctx seek:ns];}
}

int rg_review_video(void *ctx, uint8_t *dest, size_t width, size_t height, int64_t *pts, int64_t *duration) {
    @autoreleasepool {
        RGReviewReader *handle = (__bridge RGReviewReader *)ctx;
        CMSampleBufferRef sample = [handle.output copyNextSampleBuffer];
        if (!sample) return handle.reader.status == AVAssetReaderStatusFailed ? -1 : 0;
        CVPixelBufferRef pixel = CMSampleBufferGetImageBuffer(sample);
        int result = -1;
        if (pixel && CVPixelBufferGetWidth(pixel) == width && CVPixelBufferGetHeight(pixel) == height
            && CVPixelBufferLockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess) {
            size_t stride = CVPixelBufferGetBytesPerRow(pixel);
            const uint8_t *base = CVPixelBufferGetBaseAddress(pixel);
            for (size_t y = 0; y < height; y++) {
                const uint8_t *src = base + y * stride;
                for (size_t x = 0; x < width; x++, dest += 4, src += 4) {
                    dest[0] = src[2]; dest[1] = src[1]; dest[2] = src[0]; dest[3] = 255;
                }
            }
            CVPixelBufferUnlockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly);
            *pts = timestamp(CMSampleBufferGetPresentationTimeStamp(sample));
            *duration = timestamp(CMSampleBufferGetDuration(sample));
            result = 1;
        }
        CFRelease(sample);
        return result;
    }
}

int rg_review_audio(void *ctx, void *output, void *(*reserve)(void *, size_t), int64_t *pts) {
    @autoreleasepool {
        RGReviewReader *handle = (__bridge RGReviewReader *)ctx;
        CMSampleBufferRef sample = [handle.output copyNextSampleBuffer];
        if (!sample) return handle.reader.status == AVAssetReaderStatusFailed ? -1 : 0;
        CMBlockBufferRef buffer = CMSampleBufferGetDataBuffer(sample);
        int result = -1;
        if (buffer) {
            size_t bytes = CMBlockBufferGetDataLength(buffer);
            if (bytes && bytes % (sizeof(float)*2) == 0) {
                void *dest = reserve(output, bytes/sizeof(float));
                result = CMBlockBufferCopyDataBytes(buffer, 0, bytes, dest) == noErr ? 1 : -1;
                *pts = timestamp(CMSampleBufferGetPresentationTimeStamp(sample));
            }
        }
        CFRelease(sample);
        return result;
    }
}

void rg_review_close(void *ctx) {
    @autoreleasepool {
        RGReviewReader *handle = (__bridge_transfer RGReviewReader *)ctx;
        [handle.reader cancelReading];
    }
}

@interface RGReviewSpeaker : NSObject {
@public
    atomic_uint queued;
}
@property(strong) AVAudioEngine *engine;
@property(strong) AVAudioPlayerNode *player;
@property(strong) AVAudioFormat *format;
- (void)consumed;
@end
@implementation RGReviewSpeaker
- (void)consumed {
    atomic_fetch_sub_explicit(&queued, 1, memory_order_relaxed);
}
@end

void *rg_speaker_open(void) {
    @autoreleasepool {
        RGReviewSpeaker *speaker = [RGReviewSpeaker new];
        atomic_init(&speaker->queued, 0);
        speaker.engine = [AVAudioEngine new];
        speaker.player = [AVAudioPlayerNode new];
        speaker.format = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:2];
        [speaker.engine attachNode:speaker.player];
        [speaker.engine connect:speaker.player to:speaker.engine.mainMixerNode format:speaker.format];
        if (![speaker.engine startAndReturnError:NULL]) return NULL;
        [speaker.player play];
        return (__bridge_retained void *)speaker;
    }
}

int rg_speaker_ready(void *ctx) {
    @autoreleasepool {
        RGReviewSpeaker *speaker = (__bridge RGReviewSpeaker *)ctx;
        if (!speaker.engine.running || !speaker.player.playing) return -1;
        // The worker is the sole producer. Cap queued audio even if the
        // device clock stalls while the preview clock keeps advancing.
        return atomic_load_explicit(&speaker->queued, memory_order_relaxed) < 4;
    }
}

int rg_speaker_push(void *ctx, const float *source, uint32_t frames) {
    @autoreleasepool {
        RGReviewSpeaker *speaker = (__bridge RGReviewSpeaker *)ctx;
        if (!speaker.engine.running || !speaker.player.playing) return 0;
        AVAudioPCMBuffer *buffer = [[AVAudioPCMBuffer alloc] initWithPCMFormat:speaker.format frameCapacity:frames];
        if (!buffer) return 0;
        buffer.frameLength = frames;
        float *left = buffer.floatChannelData[0], *right = buffer.floatChannelData[1];
        for (uint32_t n = 0; n < frames; ++n) {
            left[n] = source[2 * n];
            right[n] = source[2 * n + 1];
        }
        __weak RGReviewSpeaker *owner = speaker;
        atomic_fetch_add_explicit(&speaker->queued, 1, memory_order_relaxed);
        [speaker.player scheduleBuffer:buffer completionHandler:^{ [owner consumed]; }];
        return 1;
    }
}

void rg_speaker_close(void *ctx) {
    @autoreleasepool {
        RGReviewSpeaker *speaker = (__bridge_transfer RGReviewSpeaker *)ctx;
        [speaker.player stop];
        [speaker.engine stop];
    }
}
