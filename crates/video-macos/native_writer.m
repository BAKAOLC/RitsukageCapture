#import <AVFoundation/AVFoundation.h>
#import <Accelerate/Accelerate.h>
#import <AudioToolbox/AudioToolbox.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <VideoToolbox/VideoToolbox.h>
#include "rg_error.h"
#include <string.h>
#include <unistd.h>

@interface RGMovie : NSObject {
@public
    AVAssetWriter *writer;
    AVAssetWriterInput *video;
    AVAssetWriterInput *audio[2];
    AVAssetWriterInputPixelBufferAdaptor *adaptor;
    CMAudioFormatDescriptionRef pcm;
    uint32_t width, height;
    uint64_t videoEnd, audioFrames[2];
}
@end

@implementation RGMovie
- (void)dealloc {
    if (pcm) CFRelease(pcm);
}
@end

const char *ritsukage_macos_last_error(const char **code) { return lastError(code); }

uint32_t ritsukage_macos_encoder_flags(void) {
    @autoreleasepool {
        uint32_t flags = 0;
        CFArrayRef encoders = NULL;
        if (VTCopyVideoEncoderList(NULL, &encoders) == noErr) {
            for (NSDictionary *encoder in (__bridge NSArray *)encoders) {
                if ([encoder[(__bridge NSString *)kVTVideoEncoderList_CodecType] unsignedIntValue] ==
                    kCMVideoCodecType_H264) {
                    flags |= 1;
                    if ([encoder[(__bridge NSString *)kVTVideoEncoderList_IsHardwareAccelerated] boolValue])
                        flags |= 2;
                }
            }
            CFRelease(encoders);
        }
        AudioFormatID aac = kAudioFormatMPEG4AAC;
        UInt32 size = 0;
        if (AudioFormatGetPropertyInfo(kAudioFormatProperty_Encoders, sizeof(aac), &aac, &size) == noErr && size)
            flags |= 4;
        return flags;
    }
}

static BOOL waitReady(RGMovie *movie, AVAssetWriterInput *input) {
    for (int attempt = 0; attempt < 5000; ++attempt) {
        if (movie->writer.status != AVAssetWriterStatusWriting)
            return fail(movie->writer.error.localizedDescription);
        if (input.readyForMoreMediaData) return YES;
        usleep(1000);
    }
    return failCode("av_writer_input_timeout");
}

void *ritsukage_macos_writer_create(const char *path, uint32_t width, uint32_t height, uint32_t fps,
                                    uint32_t bitrate, size_t tracks) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
        NSError *error = nil;
        RGMovie *movie = [RGMovie new];
        movie->writer = [AVAssetWriter assetWriterWithURL:url fileType:AVFileTypeMPEG4 error:&error];
        if (!movie->writer) {
            fail(error.localizedDescription);
            return NULL;
        }
        movie->width = width;
        movie->height = height;
        NSDictionary *settings = @{
            AVVideoCodecKey: AVVideoCodecTypeH264,
            AVVideoWidthKey: @(width), AVVideoHeightKey: @(height),
            AVVideoEncoderSpecificationKey: @{
                (__bridge NSString *)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: @YES
            },
            AVVideoCompressionPropertiesKey: @{
                AVVideoAverageBitRateKey: @(bitrate),
                AVVideoExpectedSourceFrameRateKey: @(fps),
                AVVideoMaxKeyFrameIntervalKey: @(fps * 2),
                AVVideoAllowFrameReorderingKey: @NO,
            },
        };
        movie->video = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
                                                          outputSettings:settings];
        movie->video.expectsMediaDataInRealTime = YES;
        movie->video.mediaTimeScale = 60000;
        NSDictionary *attributes = @{
            (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA),
            (__bridge NSString *)kCVPixelBufferWidthKey: @(width),
            (__bridge NSString *)kCVPixelBufferHeightKey: @(height),
            (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{},
        };
        movie->adaptor = [[AVAssetWriterInputPixelBufferAdaptor alloc]
            initWithAssetWriterInput:movie->video sourcePixelBufferAttributes:attributes];
        if (![movie->writer canAddInput:movie->video]) {
            failCode("av_writer_h264_rejected");
            return NULL;
        }
        [movie->writer addInput:movie->video];
        if (tracks) {
            AudioStreamBasicDescription asbd = {
                .mSampleRate = 48000, .mFormatID = kAudioFormatLinearPCM,
                .mFormatFlags = kAudioFormatFlagsNativeFloatPacked,
                .mBytesPerPacket = 8, .mFramesPerPacket = 1, .mBytesPerFrame = 8,
                .mChannelsPerFrame = 2, .mBitsPerChannel = 32,
            };
            if (CMAudioFormatDescriptionCreate(NULL, &asbd, 0, NULL, 0, NULL, NULL, &movie->pcm) != noErr) {
                failCode("stereo_pcm_description_failed");
                return NULL;
            }
        }
        for (size_t i = 0; i < tracks; ++i) {
            NSDictionary *aac = @{
                AVFormatIDKey: @(kAudioFormatMPEG4AAC), AVSampleRateKey: @48000,
                AVNumberOfChannelsKey: @2, AVEncoderBitRateKey: @192000,
            };
            AVAssetWriterInput *input = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                outputSettings:aac sourceFormatHint:movie->pcm];
            input.expectsMediaDataInRealTime = YES;
            if (![movie->writer canAddInput:input]) {
                failCode("av_writer_aac_rejected");
                return NULL;
            }
            movie->audio[i] = input;
            [movie->writer addInput:input];
        }
        if (![movie->writer startWriting]) {
            fail(movie->writer.error.localizedDescription);
            return NULL;
        }
        [movie->writer startSessionAtSourceTime:kCMTimeZero];
        return (__bridge_retained void *)movie;
    }
}

int ritsukage_macos_writer_write_video(void *handle, uint64_t start, uint64_t end,
                                       const uint8_t *pixels, size_t length, int bgra) {
    @autoreleasepool {
        RGMovie *movie = (__bridge RGMovie *)handle;
        size_t row = (size_t)movie->width * 4;
        if (start < movie->videoEnd || end <= start || length != row * movie->height)
            return failCode("invalid_video_frame");
        if (!waitReady(movie, movie->video)) return 0;
        CVPixelBufferRef buffer = NULL;
        CVPixelBufferPoolRef pool = movie->adaptor.pixelBufferPool;
        if (!pool || CVPixelBufferPoolCreatePixelBuffer(NULL, pool, &buffer) != kCVReturnSuccess)
            return failCode("av_writer_pixel_buffer_unavailable");
        if (CVPixelBufferLockBaseAddress(buffer, 0) != kCVReturnSuccess) {
            CVPixelBufferRelease(buffer);
            return failCode("pixel_buffer_lock_failed");
        }
        uint8_t *dst = CVPixelBufferGetBaseAddress(buffer);
        size_t stride = CVPixelBufferGetBytesPerRow(buffer);
        vImage_Error status = kvImageNoError;
        if (bgra) {
            for (uint32_t y = 0; y < movie->height; ++y) memcpy(dst + y * stride, pixels + y * row, row);
        } else {
            vImage_Buffer source = {(void *)pixels, movie->height, movie->width, row};
            vImage_Buffer target = {dst, movie->height, movie->width, stride};
            const uint8_t order[] = {2, 1, 0, 3};
            status = vImagePermuteChannels_ARGB8888(&source, &target, order, kvImageNoFlags);
        }
        CVPixelBufferUnlockBaseAddress(buffer, 0);
        BOOL written = status == kvImageNoError && [movie->adaptor appendPixelBuffer:buffer
            withPresentationTime:CMTimeMake((int64_t)start, 1000000000)];
        CVPixelBufferRelease(buffer);
        if (!written) return fail(movie->writer.error.localizedDescription);
        movie->videoEnd = end;
        return 1;
    }
}

int ritsukage_macos_writer_write_audio(void *handle, size_t track, const float *samples, size_t count) {
    @autoreleasepool {
        RGMovie *movie = (__bridge RGMovie *)handle;
        AVAssetWriterInput *input = movie->audio[track];
        if (!waitReady(movie, input)) return 0;
        size_t bytes = count * sizeof(float);
        CMBlockBufferRef block = NULL;
        OSStatus status = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, bytes, NULL, NULL, 0, bytes, 0, &block);
        if (status != noErr) return failCode("audio_block_allocation_failed");
        status = CMBlockBufferReplaceDataBytes(samples, block, 0, bytes);
        CMSampleBufferRef sample = NULL;
        if (status == noErr) {
            CMTime pts = CMTimeMake((int64_t)movie->audioFrames[track], 48000);
            CMSampleTimingInfo timing = {CMTimeMake(1, 48000), pts, kCMTimeInvalid};
            size_t size = 2 * sizeof(float);
            status = CMSampleBufferCreateReady(NULL, block, movie->pcm, count / 2, 1, &timing, 1, &size, &sample);
        }
        CFRelease(block);
        if (status != noErr) return failCode("pcm_sample_buffer_failed");
        BOOL written = [input appendSampleBuffer:sample];
        CFRelease(sample);
        if (!written) return fail(movie->writer.error.localizedDescription);
        movie->audioFrames[track] += count / 2;
        return 1;
    }
}

int ritsukage_macos_writer_finish(void *handle) {
    @autoreleasepool {
        RGMovie *movie = (__bridge RGMovie *)handle;
        if (!movie->videoEnd || (movie->audio[0] && !movie->audioFrames[0]) ||
            (movie->audio[1] && !movie->audioFrames[1]))
            return failCode("av_writer_empty_track");
        if (movie->writer.status != AVAssetWriterStatusWriting)
            return fail(movie->writer.error.localizedDescription);
        [movie->writer endSessionAtSourceTime:CMTimeMake((int64_t)movie->videoEnd, 1000000000)];
        [movie->video markAsFinished];
        [movie->audio[0] markAsFinished];
        [movie->audio[1] markAsFinished];
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        [movie->writer finishWritingWithCompletionHandler:^{ dispatch_semaphore_signal(done); }];
        if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC)))
            return failCode("av_writer_finish_timeout");
        if (movie->writer.status != AVAssetWriterStatusCompleted)
            return fail(movie->writer.error.localizedDescription);
        return 1;
    }
}

void ritsukage_macos_writer_close(void *handle) {
    @autoreleasepool {
        RGMovie *movie = (__bridge_transfer RGMovie *)handle;
        if (movie->writer.status == AVAssetWriterStatusWriting) [movie->writer cancelWriting];
    }
}
