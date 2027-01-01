#import <Foundation/Foundation.h>
#import <Vision/Vision.h>
#import <CoreGraphics/CoreGraphics.h>
#include <string.h>

static char *as_json(NSArray *values) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:values options:0 error:NULL];
    return data ? strndup((const char *)data.bytes, data.length) : NULL;
}

static VNRecognizeTextRequest *make_request(void) {
    VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
    request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
    request.usesLanguageCorrection = YES;
    return request;
}

char *rg_vision_languages(void) {
    @autoreleasepool {
        NSArray *languages = [make_request() supportedRecognitionLanguagesAndReturnError:NULL];
        return languages ? as_json(languages) : NULL;
    }
}

void rg_vision_free(char *data) { free(data); }

char *rg_vision_ocr(const uint8_t *pixels, uint32_t width, uint32_t height, const char *language) {
    @autoreleasepool {
        VNRecognizeTextRequest *request = make_request();
        if (*language) {
            NSString *tag = [NSString stringWithUTF8String:language];
            request.recognitionLanguages = @[tag];
        } else if (@available(macOS 13.0, *)) {
            request.automaticallyDetectsLanguage = YES;
        } else {
            request.recognitionLanguages = [NSLocale preferredLanguages];
        }
        CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, pixels, (size_t)width * height, NULL);
        CGColorSpaceRef space = CGColorSpaceCreateDeviceGray();
        CGImageRef image = CGImageCreate(width, height, 8, 8, width, space, (CGBitmapInfo)kCGImageAlphaNone, provider, NULL, false, kCGRenderingIntentDefault);
        CGDataProviderRelease(provider);
        CGColorSpaceRelease(space);
        if (!image) return NULL;
        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:image options:@{}];
        BOOL ok = [handler performRequests:@[request] error:NULL];
        CGImageRelease(image);
        if (!ok) return NULL;
        NSMutableArray *items = [NSMutableArray array];
        for (VNRecognizedTextObservation *line in request.results) {
            VNRecognizedText *text = [line topCandidates:1].firstObject;
            if (!text.string.length) continue;
            CGRect box = line.boundingBox;
            [items addObject:@{@"text":text.string, @"confidence":@(text.confidence),
               @"bounds":@[@(CGRectGetMinX(box)*width), @((1-CGRectGetMaxY(box))*height),
                           @(box.size.width*width), @(box.size.height*height)]}];
        }
        return as_json(items);
    }
}
