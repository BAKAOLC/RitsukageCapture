#import <AppKit/AppKit.h>

int32_t rc_print_rgba(const uint8_t *pixels, uint32_t width, uint32_t height, const char *title) {
    __block int32_t result = -1;
    void (^show)(void) = ^{
        @autoreleasepool {
            NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc]
                initWithBitmapDataPlanes:NULL pixelsWide:width pixelsHigh:height
                bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO
                colorSpaceName:NSCalibratedRGBColorSpace bitmapFormat:NSBitmapFormatAlphaNonpremultiplied
                bytesPerRow:(NSInteger)width * 4 bitsPerPixel:32];
            if (!bitmap) return;
            memcpy(bitmap.bitmapData, pixels, (size_t)width * height * 4);
            NSSize size = NSMakeSize(width * 0.75, height * 0.75);
            bitmap.size = size;
            NSImage *image = [[NSImage alloc] initWithSize:size];
            [image addRepresentation:bitmap];
            NSImageView *view = [[NSImageView alloc] initWithFrame:NSMakeRect(0,0,size.width,size.height)];
            view.image = image;
            NSPrintInfo *info = [NSPrintInfo.sharedPrintInfo copy];
            info.horizontalPagination = NSPrintingPaginationModeFit;
            info.verticalPagination = NSPrintingPaginationModeFit;
            info.horizontallyCentered = YES;
            info.verticallyCentered = YES;
            NSPrintOperation *job = [NSPrintOperation printOperationWithView:view printInfo:info];
            if (!job) return;
            job.jobTitle = [NSString stringWithUTF8String:title];
            job.showsPrintPanel = YES;
            job.showsProgressPanel = YES;
            result = [job runOperation] ? 1 : 0;
        }
    };
    if (NSThread.isMainThread) show();
    else dispatch_sync(dispatch_get_main_queue(), show);
    return result;
}
