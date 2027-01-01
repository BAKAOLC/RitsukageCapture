#import <AppKit/AppKit.h>
#include <stdbool.h>
#include <string.h>

char *rg_speech_voices(void) {
    @autoreleasepool {
        NSMutableArray *voices = [NSMutableArray array];
        NSString *preferred = [NSSpeechSynthesizer defaultVoice];
        for (NSString *voice in [NSSpeechSynthesizer availableVoices]) {
            NSDictionary *attributes = [NSSpeechSynthesizer attributesForVoice:voice];
            NSString *locale = attributes[NSVoiceLocaleIdentifier] ?: @"";
            NSArray *item = @[voice, [locale stringByReplacingOccurrencesOfString:@"_" withString:@"-"]];
            if ([voice isEqualToString:preferred]) [voices insertObject:item atIndex:0];
            else [voices addObject:item];
        }
        NSData *data = [NSJSONSerialization dataWithJSONObject:voices options:0 error:NULL];
        return data ? strndup((const char *)data.bytes, data.length) : NULL;
    }
}

void *rg_speech_begin(const char *voice, const char *content) {
    @autoreleasepool {
        NSSpeechSynthesizer *speaker = [[NSSpeechSynthesizer alloc]
            initWithVoice:[NSString stringWithUTF8String:voice]];
        // Recognized text must not be interpreted as embedded speech commands.
        NSString *text = [[NSString stringWithUTF8String:content]
            stringByReplacingOccurrencesOfString:@"[" withString:@"[ "];
        if (![speaker startSpeakingString:text]) return NULL;
        return (__bridge_retained void *)speaker;
    }
}

bool rg_speech_playing(void *handle) {
    @autoreleasepool {
        NSSpeechSynthesizer *speaker = (__bridge NSSpeechSynthesizer *)handle;
        NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:0.025];
        [[NSRunLoop currentRunLoop] runUntilDate:deadline];
        // A worker with no run-loop sources can return immediately.
        [NSThread sleepUntilDate:deadline];
        return speaker.isSpeaking;
    }
}

void rg_speech_end(void *handle) {
    @autoreleasepool {
        NSSpeechSynthesizer *speaker = (__bridge_transfer NSSpeechSynthesizer *)handle;
        if (speaker.isSpeaking) [speaker stopSpeaking];
    }
}
