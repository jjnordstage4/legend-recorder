#import "LegendMac.h"

#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <AVFoundation/AVFoundation.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>

#import <math.h>
#import <stdlib.h>
#import <string.h>
#import <unistd.h>

#pragma mark - Helpers

typedef NS_ENUM(NSInteger, LRState) {
    LRStateIdle = 0,
    LRStatePreparing,
    LRStateRecording,
    LRStatePaused,
    LRStateFinalizing,
    LRStateCompleted,
    LRStateError,
};

static NSString *LegendStateName(LRState state) {
    switch (state) {
        case LRStateIdle: return @"idle";
        case LRStatePreparing: return @"preparing";
        case LRStateRecording: return @"recording";
        case LRStatePaused: return @"paused";
        case LRStateFinalizing: return @"finalizing";
        case LRStateCompleted: return @"completed";
        case LRStateError: return @"error";
    }
    return @"error";
}

static char *LegendCopyJSONString(id object) {
    if (!object) {
        return NULL;
    }
    NSData *data = [NSJSONSerialization dataWithJSONObject:object options:0 error:NULL];
    if (!data) {
        return NULL;
    }
    NSString *string = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (!string || !string.UTF8String) {
        return NULL;
    }
    return strdup(string.UTF8String);
}

static NSError *LegendError(NSString *message) {
    return [NSError errorWithDomain:@"so.legend.recorder"
                               code:1
                           userInfo:@{NSLocalizedDescriptionKey: message}];
}

static BOOL LegendHasScreenPermission(void) {
    @try {
        return CGPreflightScreenCaptureAccess();
    } @catch (NSException *exception) {
        fprintf(stderr, "legend: screen permission probe failed: %s\n",
                (exception.reason ?: @"unknown").UTF8String);
        return NO;
    }
}

static NSString *LegendPermissionState(void) {
    return LegendHasScreenPermission() ? @"granted" : @"denied";
}

static NSString *LegendMicrophonePermissionState(void) {
    @try {
        switch ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio]) {
            case AVAuthorizationStatusAuthorized: return @"granted";
            case AVAuthorizationStatusNotDetermined: return @"not_determined";
            case AVAuthorizationStatusDenied: return @"denied";
            case AVAuthorizationStatusRestricted: return @"restricted";
        }
    } @catch (NSException *exception) {
        fprintf(stderr, "legend: microphone permission probe failed: %s\n",
                (exception.reason ?: @"unknown").UTF8String);
    }
    return @"unknown";
}

static NSArray *LegendInventory(NSString *label, NSArray * (^producer)(void)) {
    @try {
        NSArray *inventory = producer();
        return inventory ?: @[];
    } @catch (NSException *exception) {
        fprintf(stderr, "legend: %s inventory failed: %s\n",
                label.UTF8String, (exception.reason ?: @"unknown").UTF8String);
        return @[];
    }
}

#pragma mark - Display and audio inventory

static NSArray<NSScreen *> *LegendScreens(void) {
    if (![NSThread isMainThread] || NSApp == nil) {
        return @[];
    }
    @try {
        return [NSScreen screens] ?: @[];
    } @catch (NSException *exception) {
        fprintf(stderr, "legend: NSScreen access failed: %s\n",
                (exception.reason ?: @"unknown").UTF8String);
        return @[];
    }
}

/// Backing scale for a display without relying on NSApp or the main thread.
///
/// `CGDisplayModeGetWidth` is measured in points and
/// `CGDisplayModeGetPixelWidth` in physical pixels, so their ratio is the
/// backing scale even when the CLI has not created an NSApplication. The
/// NSScreen path is only a fallback for unusual modes where CoreGraphics
/// cannot report a usable ratio.
static CGFloat LegendCaptureScaleForDisplay(CGDirectDisplayID displayID) {
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(displayID);
    if (mode) {
        size_t pointWidth = CGDisplayModeGetWidth(mode);
        size_t pixelWidth = CGDisplayModeGetPixelWidth(mode);
        CGFloat scale = 0.0;
        if (pointWidth > 0 && pixelWidth > 0) {
            scale = (CGFloat)pixelWidth / (CGFloat)pointWidth;
        }
        CGDisplayModeRelease(mode);
        if (scale >= 1.0 && scale <= 4.0) {
            return scale;
        }
    }

    for (NSScreen *screen in LegendScreens()) {
        NSNumber *number = screen.deviceDescription[@"NSScreenNumber"];
        if (number && number.unsignedIntValue == displayID && screen.backingScaleFactor > 0.0) {
            return screen.backingScaleFactor;
        }
    }
    return 1.0;
}

static NSArray<NSDictionary *> *LegendDisplays(void) {
    uint32_t count = 0;
    if (CGGetActiveDisplayList(0, NULL, &count) != kCGErrorSuccess || count == 0) {
        return @[];
    }

    CGDirectDisplayID *ids = malloc(sizeof(CGDirectDisplayID) * count);
    if (!ids) {
        return @[];
    }
    if (CGGetActiveDisplayList(count, ids, &count) != kCGErrorSuccess) {
        free(ids);
        return @[];
    }

    NSArray<NSScreen *> *screens = LegendScreens();
    NSMutableArray<NSDictionary *> *result = [NSMutableArray arrayWithCapacity:count];

    for (uint32_t index = 0; index < count; index++) {
        CGDirectDisplayID displayID = ids[index];
        CGDisplayModeRef mode = CGDisplayCopyDisplayMode(displayID);

        size_t pixelWidth = mode ? CGDisplayModeGetPixelWidth(mode) : (size_t)CGDisplayPixelsWide(displayID);
        size_t pixelHeight = mode ? CGDisplayModeGetPixelHeight(mode) : (size_t)CGDisplayPixelsHigh(displayID);
        double refresh = mode ? CGDisplayModeGetRefreshRate(mode) : 0.0;
        if (mode) {
            CGDisplayModeRelease(mode);
        }
        if (refresh <= 0.0) {
            refresh = 60.0;
        }

        NSScreen *matching = nil;
        for (NSScreen *screen in screens) {
            NSNumber *number = screen.deviceDescription[@"NSScreenNumber"];
            if (number && number.unsignedIntValue == displayID) {
                matching = screen;
                break;
            }
        }

        NSString *name = matching.localizedName;
        if (name.length == 0) {
            name = [NSString stringWithFormat:@"Display %u", (unsigned)displayID];
        }
        CGFloat scale = LegendCaptureScaleForDisplay(displayID);

        [result addObject:@{
            @"id": @(displayID),
            @"name": name,
            @"width": @(pixelWidth),
            @"height": @(pixelHeight),
            @"refresh_hz": @(refresh),
            @"scale_factor": @(scale),
            @"is_primary": CGDisplayIsMain(displayID) ? @YES : @NO,
        }];
    }

    free(ids);
    return result;
}

static CGDirectDisplayID LegendDisplayContainingRect(CGRect rect) {
    CGPoint center = CGPointMake(CGRectGetMidX(rect), CGRectGetMidY(rect));
    uint32_t count = 0;
    if (CGGetActiveDisplayList(0, NULL, &count) != kCGErrorSuccess || count == 0) {
        return CGMainDisplayID();
    }
    CGDirectDisplayID *ids = malloc(sizeof(CGDirectDisplayID) * count);
    if (!ids) {
        return CGMainDisplayID();
    }
    CGDirectDisplayID result = CGMainDisplayID();
    if (CGGetActiveDisplayList(count, ids, &count) == kCGErrorSuccess) {
        for (uint32_t index = 0; index < count; index++) {
            if (CGRectContainsPoint(CGDisplayBounds(ids[index]), center)) {
                result = ids[index];
                break;
            }
        }
    }
    free(ids);
    return result;
}

static CGFloat LegendScaleForDisplay(CGDirectDisplayID displayID) {
    return LegendCaptureScaleForDisplay(displayID);
}

/// On-screen windows the user can choose, sized in physical pixels so the
/// recording resolution matches what the display actually shows.
static NSArray<NSDictionary *> *LegendWindows(void) {
    if (!LegendHasScreenPermission()) {
        return @[];
    }

    CFArrayRef info = CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID);
    if (!info) {
        return @[];
    }
    NSArray *entries = CFBridgingRelease(info);
    NSMutableArray<NSDictionary *> *result = [NSMutableArray array];
    pid_t ownPID = getpid();

    for (NSDictionary *entry in entries) {
        if (result.count >= 80) {
            break;
        }

        NSNumber *layer = entry[(id)kCGWindowLayer];
        if (![layer isKindOfClass:[NSNumber class]] || layer.intValue != 0) {
            continue;
        }

        NSNumber *alpha = entry[(id)kCGWindowAlpha];
        if ([alpha isKindOfClass:[NSNumber class]] && alpha.doubleValue <= 0.0) {
            continue;
        }

        NSNumber *ownerPID = entry[(id)kCGWindowOwnerPID];
        if ([ownerPID isKindOfClass:[NSNumber class]] && ownerPID.intValue == ownPID) {
            continue;
        }

        NSNumber *windowID = entry[(id)kCGWindowNumber];
        if (![windowID isKindOfClass:[NSNumber class]]) {
            continue;
        }

        NSString *title = entry[(id)kCGWindowName];
        if (![title isKindOfClass:[NSString class]] || title.length == 0) {
            continue;
        }

        NSDictionary *bounds = entry[(id)kCGWindowBounds];
        CGRect rect = CGRectZero;
        if (![bounds isKindOfClass:[NSDictionary class]] ||
            !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bounds, &rect)) {
            continue;
        }
        if (rect.size.width < 120.0 || rect.size.height < 80.0) {
            continue;
        }

        CGDirectDisplayID displayID = LegendDisplayContainingRect(rect);
        CGFloat scale = LegendScaleForDisplay(displayID);
        NSString *owner = entry[(id)kCGWindowOwnerName];
        if (![owner isKindOfClass:[NSString class]]) {
            owner = @"";
        }
        // WindowManager's gesture-blocking overlays and similar system chrome
        // are on layer 0 but are not application windows.
        if ([owner isEqualToString:@"WindowManager"] ||
            [owner isEqualToString:@"Dock"] ||
            [owner isEqualToString:@"Window Server"] ||
            [owner isEqualToString:@"Control Center"] ||
            [owner isEqualToString:@"Notification Center"]) {
            continue;
        }

        [result addObject:@{
            @"id": @(windowID.unsignedLongLongValue),
            @"title": title,
            @"app_name": owner,
            @"width": @(llround(rect.size.width * scale)),
            @"height": @(llround(rect.size.height * scale)),
            @"display_id": @(displayID),
        }];
    }

    return result;
}

static NSArray<NSDictionary *> *LegendMicrophones(void) {
    AudioObjectPropertyAddress devicesAddress = {
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };

    UInt32 size = 0;
    if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &devicesAddress, 0, NULL, &size) != noErr ||
        size == 0) {
        return @[];
    }

    UInt32 deviceCount = size / sizeof(AudioDeviceID);
    AudioDeviceID *devices = malloc(size);
    if (!devices) {
        return @[];
    }
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &devicesAddress, 0, NULL, &size, devices) != noErr) {
        free(devices);
        return @[];
    }

    AudioDeviceID defaultInput = kAudioObjectUnknown;
    UInt32 defaultSize = sizeof(defaultInput);
    AudioObjectPropertyAddress defaultAddress = {
        kAudioHardwarePropertyDefaultInputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    AudioObjectGetPropertyData(kAudioObjectSystemObject, &defaultAddress, 0, NULL, &defaultSize, &defaultInput);

    NSMutableArray<NSDictionary *> *result = [NSMutableArray array];

    for (UInt32 index = 0; index < deviceCount; index++) {
        AudioDeviceID device = devices[index];

        AudioObjectPropertyAddress configAddress = {
            kAudioDevicePropertyStreamConfiguration,
            kAudioObjectPropertyScopeInput,
            kAudioObjectPropertyElementMain,
        };
        UInt32 configSize = 0;
        if (AudioObjectGetPropertyDataSize(device, &configAddress, 0, NULL, &configSize) != noErr || configSize == 0) {
            continue;
        }

        AudioBufferList *buffers = malloc(configSize);
        if (!buffers) {
            continue;
        }
        BOOL hasInput = NO;
        if (AudioObjectGetPropertyData(device, &configAddress, 0, NULL, &configSize, buffers) == noErr) {
            for (UInt32 bufferIndex = 0; bufferIndex < buffers->mNumberBuffers; bufferIndex++) {
                if (buffers->mBuffers[bufferIndex].mNumberChannels > 0) {
                    hasInput = YES;
                    break;
                }
            }
        }
        free(buffers);

        if (!hasInput) {
            continue;
        }

        NSString *name = @"Microphone";
        CFStringRef cfName = NULL;
        UInt32 nameSize = sizeof(cfName);
        AudioObjectPropertyAddress nameAddress = {
            kAudioObjectPropertyName,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain,
        };
        if (AudioObjectGetPropertyData(device, &nameAddress, 0, NULL, &nameSize, &cfName) == noErr && cfName) {
            name = (__bridge_transfer NSString *)cfName;
        }

        NSString *uid = nil;
        CFStringRef cfUID = NULL;
        UInt32 uidSize = sizeof(cfUID);
        AudioObjectPropertyAddress uidAddress = {
            kAudioDevicePropertyDeviceUID,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain,
        };
        if (AudioObjectGetPropertyData(device, &uidAddress, 0, NULL, &uidSize, &cfUID) == noErr && cfUID) {
            uid = (__bridge_transfer NSString *)cfUID;
        }
        if (uid.length == 0) {
            uid = [NSString stringWithFormat:@"audio-device-%u", (unsigned)device];
        }

        [result addObject:@{
            @"id": uid,
            @"name": name.length > 0 ? name : @"Microphone",
            @"is_default": (device == defaultInput) ? @YES : @NO,
        }];
    }

    free(devices);
    return result;
}

#pragma mark - Encoder probing

static void LegendNoopEncodeOutput(void *refCon,
                                   void *sourceFrameRefCon,
                                   OSStatus status,
                                   VTEncodeInfoFlags infoFlags,
                                   CMSampleBufferRef sampleBuffer) {
    (void)refCon;
    (void)sourceFrameRefCon;
    (void)status;
    (void)infoFlags;
    (void)sampleBuffer;
}

static BOOL LegendVideoToolboxSupports(CMVideoCodecType codec, BOOL requireHardware, BOOL *hardwareOut) {
    VTCompressionSessionRef session = NULL;
    // Keep the specification dictionary alive for the whole call. Bridging a
    // block-local would let ARC release it before VideoToolbox reads it.
    NSDictionary *specificationDictionary = nil;

    if (requireHardware) {
        specificationDictionary = @{
            (__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: @YES,
        };
    }

    OSStatus status = VTCompressionSessionCreate(kCFAllocatorDefault,
                                                 1920,
                                                 1080,
                                                 codec,
                                                 (__bridge CFDictionaryRef)specificationDictionary,
                                                 NULL,
                                                 NULL,
                                                 LegendNoopEncodeOutput,
                                                 NULL,
                                                 &session);
    if (status != noErr || session == NULL) {
        if (session) {
            VTCompressionSessionInvalidate(session);
            CFRelease(session);
        }
        return NO;
    }

    if (hardwareOut) {
        *hardwareOut = requireHardware;
    }
    VTCompressionSessionInvalidate(session);
    CFRelease(session);
    return YES;
}

static NSArray<NSDictionary *> *LegendEncoders(void) {
    NSMutableArray<NSDictionary *> *result = [NSMutableArray array];

    NSArray<NSDictionary *> *codecs = @[
        @{@"id": @"h264", @"name": @"H.264", @"type": @(kCMVideoCodecType_H264)},
        @{@"id": @"hevc", @"name": @"HEVC", @"type": @(kCMVideoCodecType_HEVC)},
    ];

    for (NSDictionary *codec in codecs) {
        CMVideoCodecType type = (CMVideoCodecType)[codec[@"type"] unsignedIntValue];
        BOOL supported = LegendVideoToolboxSupports(type, NO, NULL);
        if (!supported) {
            continue;
        }
        BOOL hardware = LegendVideoToolboxSupports(type, YES, NULL);
        [result addObject:@{
            @"codec": codec[@"id"],
            @"name": [NSString stringWithFormat:@"VideoToolbox %@", codec[@"name"]],
            @"hardware": hardware ? @YES : @NO,
        }];
    }

    return result;
}

static NSDictionary *LegendCapabilities(void) {
    NSOperatingSystemVersion osVersion = [[NSProcessInfo processInfo] operatingSystemVersion];
    NSString *version = [NSString stringWithFormat:@"%ld.%ld.%ld",
                         (long)osVersion.majorVersion,
                         (long)osVersion.minorVersion,
                         (long)osVersion.patchVersion];

    NSString *microphonePermission = LegendMicrophonePermissionState();
    NSArray<NSDictionary *> *microphones = LegendMicrophones();

    id systemAudio;
    if (@available(macOS 13.0, *)) {
        if (!LegendHasScreenPermission()) {
            systemAudio = @{
                @"state": @"requires_permission",
                @"detail": @"Screen Recording permission is required to capture system audio.",
            };
        } else {
            systemAudio = @{@"state": @"supported"};
        }
    } else {
        systemAudio = @{
            @"state": @"unavailable",
            @"reason": @"Built-in system audio capture requires macOS 13 or newer.",
        };
    }

    id microphoneCapture;
    if (![microphonePermission isEqualToString:@"granted"]) {
        microphoneCapture = @{
            @"state": @"requires_permission",
            @"detail": @"Allow microphone access to record a microphone track.",
        };
    } else if (microphones.count == 0) {
        microphoneCapture = @{
            @"state": @"unavailable",
            @"reason": @"No microphone input devices were found.",
        };
    } else {
        microphoneCapture = @{@"state": @"supported"};
    }

    NSMutableArray<NSString *> *limitations = [NSMutableArray arrayWithArray:@[
        @"MP4 output is the only implemented container in this build.",
        @"Legend can hide its own windows from display capture, including the recording HUD; this is on by default.",
        @"Pause removes paused time from the timeline; a short frame gap is possible.",
        @"Software-only encoder selection is not exposed; AVFoundation selects the encoder unless hardware is required.",
        @"The macOS 12.0–12.2 compatibility capture path is not implemented; this backend uses ScreenCaptureKit (12.3+).",
    ]];
    if (!LegendHasScreenPermission()) {
        [limitations insertObject:@"Screen Recording permission has not been granted to this app." atIndex:0];
    }

    NSArray *displays = LegendInventory(@"display", ^NSArray * {
        return LegendDisplays();
    });
    NSArray *encoders = LegendInventory(@"encoder", ^NSArray * {
        return LegendEncoders();
    });
    NSArray *windows = LegendInventory(@"window", ^NSArray * {
        return LegendWindows();
    });
    id windowCapture;
    if (!LegendHasScreenPermission()) {
        windowCapture = @{
            @"state": @"requires_permission",
            @"detail": @"Screen Recording permission is required to list and record windows.",
        };
    } else if (windows.count == 0) {
        windowCapture = @{
            @"state": @"unavailable",
            @"reason": @"No on-screen windows were found to record.",
        };
    } else {
        windowCapture = @{@"state": @"supported"};
    }
#if defined(__arm64__) || defined(__aarch64__)
    NSString *arch = @"aarch64";
#else
    NSString *arch = @"x86_64";
#endif

    return @{
        @"os_name": @"macOS",
        @"os_version": version,
        @"arch": arch,
        @"capture_backend": @"ScreenCaptureKit",
        @"screen_capture_permission": LegendPermissionState(),
        @"microphone_permission": microphonePermission,
        @"system_audio": systemAudio,
        @"microphone_capture": microphoneCapture,
        @"displays": displays,
        @"windows": windows,
        @"window_capture": windowCapture,
        @"region_capture": @{@"state": @"supported"},
        @"microphones": microphones,
        @"encoders": encoders,
        @"limitations": limitations,
    };
}

char *legend_capabilities_json(void) {
    @autoreleasepool {
        @try {
            return LegendCopyJSONString(LegendCapabilities());
        } @catch (NSException *exception) {
            fprintf(stderr, "legend: capability detection exception: %s\n",
                    (exception.reason ?: @"unknown").UTF8String);
            return NULL;
        }
    }
}

void legend_string_free(char *value) {
    free(value);
}

int legend_screen_capture_permission_granted(void) {
    return LegendHasScreenPermission() ? 1 : 0;
}

static void LegendOpenScreenRecordingSettings(void) {
    NSURL *url = [NSURL URLWithString:
        @"x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"];
    if (url) {
        [[NSWorkspace sharedWorkspace] openURL:url];
    }
}

void legend_open_screen_capture_settings(void) {
    LegendOpenScreenRecordingSettings();
}

int legend_request_screen_capture_permission(void) {
    if (LegendHasScreenPermission()) {
        return 1;
    }
    return CGRequestScreenCaptureAccess() ? 1 : 0;
}

/// Ad-hoc signed builds get a new cdhash every time they are rebuilt, which
/// leaves macOS holding a Screen Recording record that no longer matches the
/// current binary. In that state CGRequestScreenCaptureAccess returns false
/// without showing a prompt. Resetting this app's own TCC record lets macOS
/// ask again for the binary that is running now.
int legend_repair_screen_capture_permission(void) {
    if (LegendHasScreenPermission()) {
        return 1;
    }

    NSString *bundleID = [[NSBundle mainBundle] bundleIdentifier];
    if (bundleID.length == 0) {
        bundleID = @"so.legend.recorder";
    }

    NSTask *task = [[NSTask alloc] init];
    task.launchPath = @"/usr/bin/tccutil";
    task.arguments = @[@"reset", @"ScreenCapture", bundleID];
    NSPipe *errorPipe = [NSPipe pipe];
    task.standardError = errorPipe;
    @try {
        [task launch];
        [task waitUntilExit];
    } @catch (NSException *exception) {
        fprintf(stderr, "legend: could not reset Screen Recording permission: %s\n",
                (exception.reason ?: @"unknown").UTF8String);
        return 0;
    }

    if (task.terminationStatus != 0) {
        NSData *errorData = [errorPipe.fileHandleForReading readDataToEndOfFile];
        NSString *errorText = [[NSString alloc] initWithData:errorData
                                                    encoding:NSUTF8StringEncoding];
        fprintf(stderr, "legend: tccutil reset failed (%d): %s\n",
                task.terminationStatus, (errorText ?: @"").UTF8String);
        return 0;
    }

    // The TCC daemon applies the reset asynchronously; give it a moment before
    // asking so the prompt is not swallowed by a cached denial.
    usleep(600 * 1000);
    return CGRequestScreenCaptureAccess() ? 1 : 0;
}

/// Restart Legend from its own app bundle. Used after granting Screen
/// Recording, because macOS activates some permissions only on relaunch.
void legend_apply_app_appearance(int dark) {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSAppearance *appearance = [NSAppearance
            appearanceNamed:dark ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
        for (NSWindow *window in NSApp.windows) {
            window.appearance = appearance;
        }
    });
}

int legend_relaunch_app(void) {
    NSString *bundlePath = [[NSBundle mainBundle] bundlePath];
    if (bundlePath.length == 0) {
        return 0;
    }

    NSTask *task = [[NSTask alloc] init];
    task.launchPath = @"/usr/bin/open";
    task.arguments = @[@"-n", bundlePath];
    NSPipe *errorPipe = [NSPipe pipe];
    task.standardError = errorPipe;
    @try {
        [task launch];
        [task waitUntilExit];
    } @catch (NSException *exception) {
        fprintf(stderr, "legend: could not relaunch: %s\n",
                (exception.reason ?: @"unknown").UTF8String);
        return 0;
    }

    if (task.terminationStatus != 0) {
        NSData *errorData = [errorPipe.fileHandleForReading readDataToEndOfFile];
        NSString *errorText = [[NSString alloc] initWithData:errorData
                                                    encoding:NSUTF8StringEncoding];
        fprintf(stderr, "legend: relaunch failed (%d): %s\n",
                task.terminationStatus, (errorText ?: @"").UTF8String);
        return 0;
    }

    // `open` has handed the launch to LaunchServices. Give the replacement
    // instance a moment to come up before the caller quits this one.
    usleep(300 * 1000);
    return 1;
}

int legend_request_microphone_permission(void) {
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    if (status == AVAuthorizationStatusAuthorized) {
        return 1;
    }
    if (status == AVAuthorizationStatusNotDetermined) {
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
            (void)granted;
        }];
    }
    return 0;
}

#pragma mark - Recorder

static CMSampleBufferRef LegendRetimedSampleBuffer(CMSampleBufferRef sampleBuffer, CMTime offset) {
    if (CMTimeCompare(offset, kCMTimeZero) == 0) {
        CFRetain(sampleBuffer);
        return sampleBuffer;
    }

    CMItemCount count = CMSampleBufferGetNumSamples(sampleBuffer);
    if (count <= 0) {
        return NULL;
    }

    CMSampleTimingInfo *timings = malloc(sizeof(CMSampleTimingInfo) * (size_t)count);
    if (!timings) {
        return NULL;
    }

    if (CMSampleBufferGetSampleTimingInfoArray(sampleBuffer, count, timings, NULL) != noErr) {
        free(timings);
        return NULL;
    }

    for (CMItemCount index = 0; index < count; index++) {
        if (CMTIME_IS_VALID(timings[index].presentationTimeStamp)) {
            timings[index].presentationTimeStamp =
                CMTimeSubtract(timings[index].presentationTimeStamp, offset);
        }
        timings[index].decodeTimeStamp = kCMTimeInvalid;
    }

    CMSampleBufferRef adjusted = NULL;
    OSStatus status = CMSampleBufferCreateCopyWithNewTiming(kCFAllocatorDefault,
                                                            sampleBuffer,
                                                            count,
                                                            timings,
                                                            &adjusted);
    free(timings);
    return status == noErr ? adjusted : NULL;
}

API_AVAILABLE(macos(12.3))
@interface LegendRecorder : NSObject <SCStreamOutput, SCStreamDelegate, AVCaptureAudioDataOutputSampleBufferDelegate>
@property (nonatomic, assign) LRState state;
@property (nonatomic, strong) SCStream *stream;
@property (nonatomic, strong) AVAssetWriter *writer;
@property (nonatomic, strong) AVAssetWriterInput *videoInput;
@property (nonatomic, strong) AVAssetWriterInput *systemAudioInput;
@property (nonatomic, strong) AVAssetWriterInput *micInput;
@property (nonatomic, strong) AVAssetWriterInputPixelBufferAdaptor *adaptor;
@property (nonatomic, assign) CVPixelBufferRef lastPixelBuffer;
@property (nonatomic, strong) AVCaptureSession *micSession;
@property (nonatomic, strong) AVCaptureAudioDataOutput *micOutput;
@property (nonatomic, strong) dispatch_queue_t videoQueue;
@property (nonatomic, strong) dispatch_queue_t audioQueue;
@property (nonatomic, strong) dispatch_queue_t micQueue;
@property (nonatomic, strong) dispatch_source_t paceTimer;
@property (nonatomic, strong) NSString *path;
@property (nonatomic, strong) NSString *errorMessage;
@property (nonatomic, strong) NSString *encoderLabel;
@property (nonatomic, copy) NSString *codec;
@property (nonatomic, copy) NSString *micUID;
@property (nonatomic, assign) BOOL captureSystemAudio;
@property (nonatomic, assign) BOOL captureMicrophone;
@property (nonatomic, assign) BOOL includeCursor;
@property (nonatomic, assign) BOOL excludeOwnWindows;
@property (nonatomic, assign) int hardwareMode;
@property (nonatomic, assign) BOOL paused;
@property (nonatomic, assign) BOOL sessionStarted;
@property (nonatomic, assign) BOOL sessionEnded;
@property (nonatomic, assign) BOOL stopRequested;
@property (nonatomic, assign) BOOL finishing;
@property (nonatomic, assign) CMTime sessionStart;
@property (nonatomic, assign) CMTime lastVideoPts;
@property (nonatomic, assign) NSTimeInterval startedUptime;
@property (nonatomic, assign) NSTimeInterval pauseBeganUptime;
@property (nonatomic, assign) NSTimeInterval totalPausedSeconds;
@property (nonatomic, assign) NSTimeInterval recordedDuration;
@property (nonatomic, assign) BOOL durationFrozen;
@property (nonatomic, assign) uint64_t generation;
@property (nonatomic, assign) uint32_t displayID;
@property (nonatomic, assign) uint32_t sourceKind;
@property (nonatomic, assign) uint64_t windowID;
@property (nonatomic, assign) uint32_t regionX;
@property (nonatomic, assign) uint32_t regionY;
@property (nonatomic, assign) uint32_t regionWidth;
@property (nonatomic, assign) uint32_t regionHeight;
@property (nonatomic, assign) uint32_t outWidth;
@property (nonatomic, assign) uint32_t outHeight;
@property (nonatomic, assign) uint32_t fps;
@property (nonatomic, assign) uint32_t bitrate;
@property (nonatomic, assign) uint64_t framesAppended;
@property (nonatomic, assign) uint64_t framesDropped;
@property (nonatomic, assign) uint64_t framesSkipped;
@property (nonatomic, assign) uint64_t audioFrames;
@end

@implementation LegendRecorder

- (instancetype)init {
    self = [super init];
    if (self) {
        _state = LRStateIdle;
        _videoQueue = dispatch_queue_create("so.legend.recorder.video", DISPATCH_QUEUE_SERIAL);
        _audioQueue = dispatch_queue_create("so.legend.recorder.audio", DISPATCH_QUEUE_SERIAL);
        _micQueue = dispatch_queue_create("so.legend.recorder.mic", DISPATCH_QUEUE_SERIAL);
        _lastVideoPts = kCMTimeInvalid;
        _sessionStart = kCMTimeInvalid;
        _finishing = NO;
    }
    return self;
}

- (void)dealloc {
    if (_paceTimer) {
        dispatch_source_cancel(_paceTimer);
    }
    CVPixelBufferRelease(_lastPixelBuffer);
}

- (int)startWithPath:(NSString *)path
               display:(uint32_t)displayID
            sourceKind:(uint32_t)sourceKind
              windowID:(uint64_t)windowID
               regionX:(uint32_t)regionX
               regionY:(uint32_t)regionY
           regionWidth:(uint32_t)regionWidth
          regionHeight:(uint32_t)regionHeight
                 width:(uint32_t)width
                height:(uint32_t)height
                   fps:(uint32_t)fps
                 codec:(NSString *)codec
              hardware:(int)hardwareMode
           systemAudio:(BOOL)systemAudio
            microphone:(NSString *)microphoneUID
               bitrate:(uint32_t)bitrate
          includeCursor:(BOOL)includeCursor
       excludeOwnWindows:(BOOL)excludeOwnWindows {
    if (path.length == 0 || codec.length == 0) {
        [self failWithMessage:@"Invalid recording parameters."];
        return -4;
    }
    if (width < 16 || height < 16 || width > 8192 || height > 8192) {
        [self failWithMessage:@"Output size must be between 16×16 and 8192×8192."];
        return -4;
    }
    if (fps == 0 || fps > 240) {
        [self failWithMessage:@"Frame rate must be between 1 and 240 FPS."];
        return -4;
    }
    if (bitrate == 0) {
        [self failWithMessage:@"Bitrate must be greater than zero."];
        return -4;
    }
    if (![codec isEqualToString:@"h264"] && ![codec isEqualToString:@"hevc"]) {
        [self failWithMessage:@"AV1 encoding is not available in this build. Choose H.264 or HEVC."];
        return -5;
    }

    [self stopFramePacer];
    @synchronized(self) {
        if (self.state == LRStatePreparing || self.state == LRStateRecording ||
            self.state == LRStatePaused || self.state == LRStateFinalizing) {
            return -2;
        }

        self.path = path;
        self.displayID = displayID;
        self.sourceKind = sourceKind;
        self.windowID = windowID;
        self.regionX = regionX;
        self.regionY = regionY;
        self.regionWidth = regionWidth;
        self.regionHeight = regionHeight;
        self.outWidth = width & ~1u;
        self.outHeight = height & ~1u;
        self.fps = fps;
        self.codec = codec;
        self.hardwareMode = hardwareMode;
        self.captureSystemAudio = systemAudio;
        self.micUID = microphoneUID;
        self.captureMicrophone = microphoneUID.length > 0;
        self.bitrate = bitrate;
        self.includeCursor = includeCursor;
        self.excludeOwnWindows = excludeOwnWindows;
        _paused = NO;
        self.sessionStarted = NO;
        self.sessionEnded = NO;
        self.stopRequested = NO;
        self.finishing = NO;
        self.sessionStart = kCMTimeInvalid;
        self.lastVideoPts = kCMTimeInvalid;
        self.startedUptime = 0;
        self.pauseBeganUptime = 0;
        self.totalPausedSeconds = 0;
        self.recordedDuration = 0;
        self.durationFrozen = NO;
        self.framesAppended = 0;
        self.framesDropped = 0;
        self.framesSkipped = 0;
        self.audioFrames = 0;
        self.generation += 1;
        self.errorMessage = nil;
        self.encoderLabel = nil;
        CVPixelBufferRelease(self.lastPixelBuffer);
        self.lastPixelBuffer = NULL;
        self.writer = nil;
        self.videoInput = nil;
        self.systemAudioInput = nil;
        self.micInput = nil;
        self.adaptor = nil;
        self.stream = nil;
        self.micSession = nil;
        self.micOutput = nil;
        self.state = LRStatePreparing;
    }
    uint64_t generation = self.generation;

    if (self.captureMicrophone &&
        [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio] != AVAuthorizationStatusAuthorized) {
        [self failWithMessage:@"Microphone access is not granted. Allow Legend in System Settings → Privacy & Security → Microphone."];
        return -3;
    }

    [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                             onScreenWindowsOnly:YES
                                               completionHandler:^(SCShareableContent *content, NSError *error) {
        @synchronized(self) {
            // A previous attempt or a user stop may have superseded this
            // callback. Never let stale startup state touch a newer session.
            if (self.generation != generation || self.state != LRStatePreparing) {
                return;
            }
        }
        if (error) {
            [self failWithMessage:error.localizedDescription ?: @"Screen capture permission was not granted."];
            return;
        }
        if (!content) {
            [self failWithMessage:@"Screen capture content could not be enumerated."];
            return;
        }
        [self prepareAndStartWithContent:content generation:generation];
    }];

    return 0;
}

- (void)prepareAndStartWithContent:(SCShareableContent *)content generation:(uint64_t)generation {
    @autoreleasepool {
        @synchronized(self) {
            if (self.generation != generation || self.state != LRStatePreparing) {
                return;
            }
        }

        BOOL supportsSystemAudio = NO;
        if (@available(macOS 13.0, *)) {
            supportsSystemAudio = YES;
        }
        if (self.captureSystemAudio && !supportsSystemAudio) {
            [self failWithMessage:@"System audio capture requires macOS 13 or newer."];
            return;
        }

        NSError *error = nil;
        SCContentFilter *filter = nil;
        SCStreamConfiguration *configuration = [[SCStreamConfiguration alloc] init];
        configuration.width = self.outWidth;
        configuration.height = self.outHeight;
        configuration.minimumFrameInterval = CMTimeMake(1, (int32_t)self.fps);
        configuration.pixelFormat = kCVPixelFormatType_32BGRA;
        // Each queued BGRA frame at 8K is about 127 MB. Keep a deep queue for
        // 4K and below, where it absorbs encoder jitter, but cap 8K at three
        // buffers so capture does not exhaust memory and start swapping.
        uint64_t queuedFrameBytes = (uint64_t)self.outWidth * (uint64_t)self.outHeight * 4ull;
        configuration.queueDepth = queuedFrameBytes > 64ull * 1024ull * 1024ull ? 3 : 6;
        configuration.showsCursor = self.includeCursor;
        // Without this, a lower output resolution crops the display/window
        // instead of scaling it. Window capture already set it explicitly.
        configuration.scalesToFit = YES;

        if (self.sourceKind == 1) {
            SCWindow *target = nil;
            for (SCWindow *window in content.windows) {
                if (window.windowID == (CGWindowID)self.windowID) {
                    target = window;
                    break;
                }
            }
            if (!target) {
                [self failWithMessage:@"The selected window is no longer open."];
                return;
            }
            filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:target];
            // Independent window streams need explicit scaling when the
            // requested output differs from the window's pixel size.
            configuration.scalesToFit = YES;
        } else {
            SCDisplay *display = nil;
            for (SCDisplay *candidate in content.displays) {
                if (candidate.displayID == self.displayID) {
                    display = candidate;
                    break;
                }
            }
            if (!display) {
                [self failWithMessage:@"The selected display is no longer available."];
                return;
            }

            if (self.sourceKind == 2) {
                if (self.regionWidth < 16 || self.regionHeight < 16) {
                    [self failWithMessage:@"The selected area is too small to capture."];
                    return;
                }
                // sourceRect is in display-local points; the plan carries
                // physical pixels so it stays consistent across platforms.
                CGFloat scale = LegendScaleForDisplay(display.displayID);
                if (scale <= 0.0) {
                    scale = 1.0;
                }
                configuration.sourceRect = CGRectMake(self.regionX / scale,
                                                      self.regionY / scale,
                                                      self.regionWidth / scale,
                                                      self.regionHeight / scale);
                configuration.scalesToFit = YES;
            }

            // Privacy default: never record Legend's own setup window or HUD.
            // The setting can be turned off for users who intentionally want
            // the recording bar captured.
            NSArray<SCWindow *> *ownWindows = @[];
            if (self.excludeOwnWindows) {
                NSMutableArray<SCWindow *> *collected = [NSMutableArray array];
                pid_t ownPID = getpid();
                for (SCWindow *window in content.windows) {
                    if (window.owningApplication.processID == ownPID) {
                        [collected addObject:window];
                    }
                }
                ownWindows = collected;
            }
            filter = [[SCContentFilter alloc] initWithDisplay:display
                                            excludingWindows:ownWindows];
        }

        if (@available(macOS 13.0, *)) {
            if (self.captureSystemAudio) {
                configuration.capturesAudio = YES;
                configuration.sampleRate = 48000;
                configuration.channelCount = 2;
                configuration.excludesCurrentProcessAudio = YES;
            }
        }

        NSURL *url = [NSURL fileURLWithPath:self.path];
        self.writer = [AVAssetWriter assetWriterWithURL:url fileType:AVFileTypeMPEG4 error:&error];
        if (!self.writer) {
            [self failWithMessage:error.localizedDescription ?: @"The output file could not be created."];
            return;
        }

        BOOL hevc = [self.codec isEqualToString:@"hevc"];
        AVVideoCodecType codecType = hevc ? AVVideoCodecTypeHEVC : AVVideoCodecTypeH264;

        NSMutableDictionary *compression = [@{
            AVVideoAverageBitRateKey: @(self.bitrate),
            AVVideoExpectedSourceFrameRateKey: @(self.fps),
            AVVideoMaxKeyFrameIntervalKey: @(self.fps * 2),
            AVVideoAllowFrameReorderingKey: @NO,
        } mutableCopy];
        if (!hevc) {
            compression[AVVideoProfileLevelKey] = AVVideoProfileLevelH264HighAutoLevel;
        }

        NSMutableDictionary *videoSettings = [@{
            AVVideoCodecKey: codecType,
            AVVideoWidthKey: @(self.outWidth),
            AVVideoHeightKey: @(self.outHeight),
            AVVideoCompressionPropertiesKey: compression,
        } mutableCopy];

        if (self.hardwareMode >= 1) {
            NSString *key = self.hardwareMode == 2
                ? (__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder
                : (__bridge NSString *)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder;
            videoSettings[AVVideoEncoderSpecificationKey] = @{key: @YES};
        }

        self.videoInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
                                                           outputSettings:videoSettings];
        self.videoInput.expectsMediaDataInRealTime = YES;

        if (![self.writer canAddInput:self.videoInput]) {
            [self failWithMessage:@"The selected video encoder is not supported for this configuration."];
            return;
        }
        [self.writer addInput:self.videoInput];

        self.adaptor = [AVAssetWriterInputPixelBufferAdaptor
            assetWriterInputPixelBufferAdaptorWithAssetWriterInput:self.videoInput
                                       sourcePixelBufferAttributes:@{
            (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA),
        }];

        NSDictionary *audioSettings = @{
            AVFormatIDKey: @(kAudioFormatMPEG4AAC),
            AVSampleRateKey: @48000,
            AVNumberOfChannelsKey: @2,
            AVEncoderBitRateKey: @(160000),
        };

        if (self.captureSystemAudio) {
            self.systemAudioInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                                      outputSettings:audioSettings];
            self.systemAudioInput.expectsMediaDataInRealTime = YES;
            if (![self.writer canAddInput:self.systemAudioInput]) {
                [self failWithMessage:@"System audio could not be added to this recording."];
                return;
            }
            [self.writer addInput:self.systemAudioInput];
        }

        if (self.captureMicrophone) {
            self.micInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                              outputSettings:audioSettings];
            self.micInput.expectsMediaDataInRealTime = YES;
            if (![self.writer canAddInput:self.micInput]) {
                [self failWithMessage:@"The microphone track could not be added to this recording."];
                return;
            }
            [self.writer addInput:self.micInput];
        }

        if (![self.writer startWriting]) {
            [self failWithMessage:self.writer.error.localizedDescription ?: @"The encoder could not start."];
            return;
        }

        NSString *codecLabel = hevc ? @"HEVC" : @"H.264";
        NSString *hardwareLabel = self.hardwareMode == 2
            ? @"hardware required"
            : (self.hardwareMode == 1 ? @"hardware preferred" : @"system-selected");
        self.encoderLabel = [NSString stringWithFormat:@"%@ • %@", codecLabel, hardwareLabel];

        if (self.captureMicrophone && ![self startMicrophone:&error]) {
            [self failWithMessage:error.localizedDescription ?: @"The microphone could not be started."];
            return;
        }

        self.stream = [[SCStream alloc] initWithFilter:filter configuration:configuration delegate:self];
        NSError *outputError = nil;
        if (![self.stream addStreamOutput:self
                                     type:SCStreamOutputTypeScreen
                       sampleHandlerQueue:self.videoQueue
                                    error:&outputError]) {
            [self failWithMessage:outputError.localizedDescription ?: @"The screen output could not be attached."];
            return;
        }

        if (self.captureSystemAudio) {
            if (@available(macOS 13.0, *)) {
                if (![self.stream addStreamOutput:self
                                             type:SCStreamOutputTypeAudio
                               sampleHandlerQueue:self.audioQueue
                                            error:&outputError]) {
                    [self failWithMessage:outputError.localizedDescription ?: @"The system audio output could not be attached."];
                    return;
                }
            }
        }

        // Setup is asynchronous. A stop can arrive between the initial state
        // check and this point; do not leave an orphaned stream running.
        BOOL superseded = NO;
        @synchronized(self) {
            superseded = self.generation != generation || self.state != LRStatePreparing;
        }
        if (superseded) {
            SCStream *stream = self.stream;
            self.stream = nil;
            [stream stopCaptureWithCompletionHandler:^(NSError *stopError) {
                (void)stopError;
            }];
            AVCaptureSession *micSession = self.micSession;
            self.micSession = nil;
            [micSession stopRunning];
            [self.writer cancelWriting];
            self.writer = nil;
            return;
        }

        [self.stream startCaptureWithCompletionHandler:^(NSError *startError) {
            @synchronized(self) {
                if (self.generation != generation) {
                    return;
                }
            }
            if (startError) {
                BOOL stopping = NO;
                @synchronized(self) {
                    stopping = self.stopRequested || self.state == LRStateFinalizing;
                }
                if (stopping) {
                    [self finishWriter];
                } else {
                    [self failWithMessage:startError.localizedDescription ?: @"Screen capture could not start."];
                }
                return;
            }
            BOOL stopRequested = NO;
            BOOL startedRecording = NO;
            @synchronized(self) {
                if (self.generation != generation) {
                    return;
                }
                if (self.state == LRStatePreparing) {
                    self.state = LRStateRecording;
                    startedRecording = YES;
                } else if (self.stopRequested) {
                    self.state = LRStateFinalizing;
                }
                stopRequested = self.stopRequested;
            }
            if (startedRecording) {
                [self startFramePacer];
            }
            if (stopRequested) {
                [self finishWriter];
            }
        }];
    }
}

- (BOOL)startMicrophone:(NSError **)error {
    AVCaptureDevice *device = [AVCaptureDevice deviceWithUniqueID:self.micUID];
    if (!device) {
        if (error) {
            *error = LegendError(@"The selected microphone is no longer available.");
        }
        return NO;
    }

    AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:error];
    if (!input) {
        return NO;
    }

    AVCaptureAudioDataOutput *output = [[AVCaptureAudioDataOutput alloc] init];
    [output setSampleBufferDelegate:self queue:self.micQueue];

    AVCaptureSession *session = [[AVCaptureSession alloc] init];
    if (![session canAddInput:input]) {
        if (error) {
            *error = LegendError(@"The selected microphone could not be attached.");
        }
        return NO;
    }
    [session addInput:input];

    if (![session canAddOutput:output]) {
        if (error) {
            *error = LegendError(@"The microphone output could not be created.");
        }
        return NO;
    }
    [session addOutput:output];

    [session startRunning];
    self.micSession = session;
    self.micOutput = output;
    return YES;
}

- (BOOL)beginSessionIfNeededAt:(CMTime)pts {
    if (self.sessionStarted) {
        return YES;
    }
    if (!self.writer || self.writer.status != AVAssetWriterStatusWriting) {
        return NO;
    }
    [self.writer startSessionAtSourceTime:pts];
    if (self.writer.status == AVAssetWriterStatusFailed) {
        NSString *message = self.writer.error.localizedDescription ?: @"The recording session could not start.";
        [self failWithMessage:message];
        return NO;
    }
    self.sessionStarted = YES;
    self.sessionStart = pts;
    self.startedUptime = [NSProcessInfo processInfo].systemUptime;
    return YES;
}

/// ScreenCaptureKit only emits idle samples when it thinks the screen is
/// static, and the interval between them is not guaranteed to match the
/// requested frame rate. A lightweight timer fills those gaps from the last
/// complete image so the recording keeps a steady cadence instead of slowing
/// to whatever rate SCK happens to deliver.
- (void)startFramePacer {
    [self stopFramePacer];
    uint32_t fps = self.fps;
    if (fps == 0) {
        return;
    }

    dispatch_source_t timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER,
                                                      0,
                                                      0,
                                                      self.videoQueue);
    if (!timer) {
        return;
    }

    uint64_t interval = NSEC_PER_SEC / fps;
    // No leeway: at 120/240 FPS a half-millisecond of tolerated drift can
    // coalesce adjacent timer firings and silently lower the encoded rate.
    dispatch_source_set_timer(timer,
                              dispatch_time(DISPATCH_TIME_NOW, (int64_t)interval),
                              interval,
                              0);
    __weak typeof(self) weakSelf = self;
    dispatch_source_set_event_handler(timer, ^{
        [weakSelf appendPacedFrame];
    });
    self.paceTimer = timer;
    dispatch_resume(timer);
}

- (void)stopFramePacer {
    dispatch_source_t timer = self.paceTimer;
    self.paceTimer = nil;
    if (timer) {
        dispatch_source_cancel(timer);
    }
}

/// Append a duplicate of the last image when the media timeline has fallen at
/// least one frame behind real time. Never runs ahead of the wall clock, so a
/// slow encoder cannot build an unbounded queue of duplicate frames.
- (void)appendPacedFrame {
    @synchronized(self) {
        if (self.state != LRStateRecording || self.paused || !self.sessionStarted) {
            return;
        }
        if (!self.lastPixelBuffer || !CMTIME_IS_VALID(self.lastVideoPts)) {
            return;
        }
        if (!self.videoInput.readyForMoreMediaData) {
            return;
        }

        CMTime next = CMTimeAdd(self.lastVideoPts, CMTimeMake(1, (int32_t)self.fps));
        NSTimeInterval recorded = CMTimeGetSeconds(CMTimeSubtract(next, self.sessionStart));
        NSTimeInterval elapsed = [NSProcessInfo processInfo].systemUptime - self.startedUptime;
        elapsed -= self.totalPausedSeconds;
        if (recorded > elapsed + 0.001) {
            return;
        }

        if ([self.adaptor appendPixelBuffer:self.lastPixelBuffer withPresentationTime:next]) {
            self.framesAppended += 1;
            self.lastVideoPts = next;
        } else {
            self.framesDropped += 1;
            if (!self.errorMessage) {
                self.errorMessage = self.writer.error.localizedDescription ?: @"A duplicated video frame could not be written.";
            }
        }
    }
}

- (void)handleVideoSample:(CMSampleBufferRef)sampleBuffer {
    if (!CMSampleBufferIsValid(sampleBuffer) || !CMSampleBufferDataIsReady(sampleBuffer)) {
        return;
    }

    NSInteger frameStatus = SCFrameStatusComplete;
    CFTypeRef statusRef = CMGetAttachment(sampleBuffer,
                                          (__bridge CFStringRef)SCStreamFrameInfoStatus,
                                          NULL);
    if (statusRef) {
        NSNumber *status = (__bridge NSNumber *)statusRef;
        frameStatus = status.integerValue;
    }
    // The pacing timer owns idle frames. Accepting SCK's idle duplicates here
    // as well would double-encode static stretches and make the output frame
    // rate depend on when ScreenCaptureKit happens to wake up.
    if (frameStatus == SCFrameStatusIdle) {
        return;
    }
    if (frameStatus != SCFrameStatusComplete) {
        @synchronized(self) {
            if (self.state == LRStateRecording || self.state == LRStatePaused) {
                self.framesSkipped += 1;
            }
        }
        return;
    }

    CVPixelBufferRef samplePixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer);
    CMTime presentationTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);

    @synchronized(self) {
        if (self.state != LRStateRecording && self.state != LRStatePaused) {
            return;
        }
        if (self.paused) {
            return;
        }
        if (!samplePixelBuffer) {
            // Pre-roll and cursor-only samples can lack an image. The pacer
            // duplicates the last complete frame, so nothing is lost once one
            // image has arrived.
            if (!self.lastPixelBuffer) {
                self.framesSkipped += 1;
            }
            if (getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: skip frame without a pixel buffer (status %ld)\n",
                        (long)frameStatus);
            }
            return;
        }

        if (![self beginSessionIfNeededAt:presentationTime]) {
            return;
        }

        CMTime adjusted = CMTimeSubtract(
            presentationTime,
            CMTimeMakeWithSeconds(self.totalPausedSeconds, 1000000000));

        if (CMTIME_IS_VALID(self.lastVideoPts) && CMTimeCompare(adjusted, self.lastVideoPts) <= 0) {
            // Real content that arrives slightly behind a paced duplicate must
            // still be encoded: shift it forward instead of discarding it.
            adjusted = CMTimeAdd(self.lastVideoPts,
                                 CMTimeMake(1, (int32_t)self.fps));
        }

        if (!self.videoInput.readyForMoreMediaData) {
            self.framesDropped += 1;
            if (getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: drop frame, encoder input not ready at %.3f\n",
                        CMTimeGetSeconds(adjusted));
            }
            return;
        }

        if ([self.adaptor appendPixelBuffer:samplePixelBuffer withPresentationTime:adjusted]) {
            self.framesAppended += 1;
            self.lastVideoPts = adjusted;
            CVPixelBufferRetain(samplePixelBuffer);
            CVPixelBufferRelease(self.lastPixelBuffer);
            self.lastPixelBuffer = samplePixelBuffer;
        } else {
            self.framesDropped += 1;
            if (!self.errorMessage) {
                self.errorMessage = self.writer.error.localizedDescription ?: @"A video frame could not be written.";
            }
            if (getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: append failed at %.3f: %s\n",
                        CMTimeGetSeconds(adjusted),
                        (self.writer.error.localizedDescription ?: @"unknown").UTF8String);
            }
        }
    }
}

- (void)handleSystemAudioSample:(CMSampleBufferRef)sampleBuffer {
    @synchronized(self) {
        if (self.state != LRStateRecording && self.state != LRStatePaused) {
            return;
        }
        if (self.paused) {
            return;
        }

        CMTime presentationTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
        if (![self beginSessionIfNeededAt:presentationTime]) {
            return;
        }
        if (!self.systemAudioInput.readyForMoreMediaData) {
            return;
        }

        CMTime offset = CMTimeMakeWithSeconds(self.totalPausedSeconds, 1000000000);
        CMSampleBufferRef adjusted = LegendRetimedSampleBuffer(sampleBuffer, offset);
        if (!adjusted) {
            return;
        }
        BOOL appended = [self.systemAudioInput appendSampleBuffer:adjusted];
        CFRelease(adjusted);
        if (appended) {
            self.audioFrames += (uint64_t)CMSampleBufferGetNumSamples(sampleBuffer);
        }
    }
}

- (void)handleMicrophoneSample:(CMSampleBufferRef)sampleBuffer {
    @synchronized(self) {
        if (self.state != LRStateRecording && self.state != LRStatePaused) {
            return;
        }
        if (self.paused) {
            return;
        }

        CMTime presentationTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
        if (![self beginSessionIfNeededAt:presentationTime]) {
            return;
        }
        if (!self.micInput.readyForMoreMediaData) {
            return;
        }

        CMTime offset = CMTimeMakeWithSeconds(self.totalPausedSeconds, 1000000000);
        CMSampleBufferRef adjusted = LegendRetimedSampleBuffer(sampleBuffer, offset);
        if (!adjusted) {
            return;
        }
        BOOL appended = [self.micInput appendSampleBuffer:adjusted];
        CFRelease(adjusted);
        if (appended) {
            self.audioFrames += (uint64_t)CMSampleBufferGetNumSamples(sampleBuffer);
        }
    }
}

- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer ofType:(SCStreamOutputType)type {
    if (type == SCStreamOutputTypeScreen) {
        @autoreleasepool {
            [self handleVideoSample:sampleBuffer];
        }
    } else {
        if (@available(macOS 13.0, *)) {
            if (type == SCStreamOutputTypeAudio) {
                @autoreleasepool {
                    [self handleSystemAudioSample:sampleBuffer];
                }
            }
        }
    }
}

- (void)captureOutput:(AVCaptureOutput *)output
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
       fromConnection:(AVCaptureConnection *)connection {
    if (output != self.micOutput) {
        return;
    }
    @autoreleasepool {
        [self handleMicrophoneSample:sampleBuffer];
    }
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    BOOL shouldFinish = NO;
    @synchronized(self) {
        if (self.state == LRStateRecording || self.state == LRStatePaused) {
            [self freezeDuration];
            self.errorMessage = error.localizedDescription ?: @"Screen capture stopped unexpectedly.";
            self.state = LRStateFinalizing;
            shouldFinish = YES;
        }
    }
    if (shouldFinish) {
        [self finishWriter];
    }
}

- (void)setPaused:(BOOL)paused {
    @synchronized(self) {
        if (self.state != LRStateRecording && self.state != LRStatePaused) {
            return;
        }
        if (paused && self.state == LRStateRecording) {
            self.pauseBeganUptime = [NSProcessInfo processInfo].systemUptime;
            _paused = YES;
            self.state = LRStatePaused;
        } else if (!paused && self.state == LRStatePaused) {
            if (self.pauseBeganUptime > 0) {
                self.totalPausedSeconds +=
                    [NSProcessInfo processInfo].systemUptime - self.pauseBeganUptime;
            }
            self.pauseBeganUptime = 0;
            _paused = NO;
            self.state = LRStateRecording;
        }
    }
}

/// Freeze the active recording length at the moment capture stops. A software
/// encoder can take seconds to flush; finalization time must not be reported
/// as recorded time. Call with the lock held.
- (void)freezeDuration {
    if (self.durationFrozen) {
        return;
    }
    self.durationFrozen = YES;
    if (self.startedUptime <= 0) {
        self.recordedDuration = 0;
        return;
    }

    NSTimeInterval now = [NSProcessInfo processInfo].systemUptime;
    NSTimeInterval duration = now - self.startedUptime - self.totalPausedSeconds;
    if (self.paused && self.pauseBeganUptime > 0) {
        duration -= now - self.pauseBeganUptime;
    }
    self.recordedDuration = MAX(0, duration);
}

- (void)stop {
    @synchronized(self) {
        if (self.state != LRStatePreparing && self.state != LRStateRecording &&
            self.state != LRStatePaused) {
            return;
        }
        [self freezeDuration];
        self.state = LRStateFinalizing;
        _paused = YES;
        self.stopRequested = YES;
        if (getenv("LEGEND_DEBUG")) {
            fprintf(stderr, "legend: stop requested recorded=%.3f last=%.3f\n",
                    self.recordedDuration,
                    CMTimeGetSeconds(self.lastVideoPts));
        }
    }

    [self stopFramePacer];
    [self.micSession stopRunning];

    SCStream *stream = self.stream;
    if (stream) {
        [stream stopCaptureWithCompletionHandler:^(NSError *error) {
            (void)error;
            [self finishWriter];
        }];
    } else {
        [self finishWriter];
    }
}

- (void)finishWriter {
    [self stopFramePacer];
    [self endWriterSessionIfNeeded];
    @synchronized(self) {
        if (self.state != LRStateFinalizing || self.finishing) {
            return;
        }
        self.finishing = YES;
        if (!self.writer || self.framesAppended == 0) {
            if (self.writer && self.writer.status == AVAssetWriterStatusWriting) {
                [self.writer cancelWriting];
            }
            self.state = LRStateError;
            if (!self.errorMessage) {
                self.errorMessage = @"No frames were captured.";
            }
            self.stream = nil;
            // Capture the session this error belongs to. A new recording may
            // start before the asynchronous teardown runs.
            AVCaptureSession *micSession = self.micSession;
            self.micSession = nil;
            dispatch_async(dispatch_get_main_queue(), ^{
                [micSession stopRunning];
            });
            return;
        }
        if (self.writer.status == AVAssetWriterStatusFailed) {
            self.state = LRStateError;
            self.errorMessage = self.writer.error.localizedDescription ?: @"The recording failed.";
            self.stream = nil;
            AVCaptureSession *micSession = self.micSession;
            self.micSession = nil;
            dispatch_async(dispatch_get_main_queue(), ^{
                [micSession stopRunning];
            });
            return;
        }

        [self.videoInput markAsFinished];
        [self.systemAudioInput markAsFinished];
        [self.micInput markAsFinished];
    }

    AVAssetWriter *writer = self.writer;
    [writer finishWritingWithCompletionHandler:^{
        @synchronized(self) {
            unsigned long long fileSize = 0;
            if (self.path.length > 0) {
                NSDictionary *attributes = [[NSFileManager defaultManager]
                    attributesOfItemAtPath:self.path error:NULL];
                fileSize = [attributes[NSFileSize] unsignedLongLongValue];
            }
            if (writer.status == AVAssetWriterStatusCompleted && fileSize > 0) {
                self.state = LRStateCompleted;
            } else {
                self.state = LRStateError;
                if (writer.status == AVAssetWriterStatusCompleted) {
                    self.errorMessage = @"The finalized MP4 is empty.";
                } else {
                    self.errorMessage = writer.error.localizedDescription ?: @"The file could not be finalized.";
                }
            }
            self.stream = nil;
        }
        AVCaptureSession *micSession = self.micSession;
        self.micSession = nil;
        [micSession stopRunning];
    }];
}

/// If an encoder fell behind real time, the last encoded sample can be far
/// behind the recorded duration; an MP4 then ends early and loses the tail of
/// the capture. Ending the writer session at the frozen wall-clock time lets
/// AVFoundation extend the final sample to cover the full recording without
/// inventing frames or a large PTS gap.
- (void)endWriterSessionIfNeeded {
    @synchronized(self) {
        if (self.sessionEnded || !self.sessionStarted || !self.writer ||
            self.writer.status != AVAssetWriterStatusWriting || self.recordedDuration <= 0) {
            return;
        }
        self.sessionEnded = YES;
        CMTime target = CMTimeAdd(self.sessionStart,
                                  CMTimeMakeWithSeconds(self.recordedDuration, 1000000000));
        if (CMTIME_IS_VALID(target) && CMTimeCompare(target, self.lastVideoPts) > 0) {
            [self.writer endSessionAtSourceTime:target];
            if (getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: end session at %.3f (last frame %.3f)\n",
                        CMTimeGetSeconds(target), CMTimeGetSeconds(self.lastVideoPts));
            }
        }
    }
}

- (void)failWithMessage:(NSString *)message {
    [self stopFramePacer];
    AVCaptureSession *micSession = nil;
    SCStream *stream = nil;
    AVAssetWriter *writer = nil;
    @synchronized(self) {
        // A failure callback can race with a user stop. Once finalization has
        // begun, keep the stop path authoritative; finishWriter reports the
        // real encoder/file error if there is one.
        if (self.state == LRStateFinalizing || self.state == LRStateCompleted) {
            if (!self.errorMessage) {
                self.errorMessage = message;
            }
            return;
        }
        [self freezeDuration];
        self.state = LRStateError;
        self.errorMessage = message;
        _paused = NO;
        self.stopRequested = NO;
        self.finishing = YES;

        // Detach this session's resources while holding the lock, then tear
        // them down outside it. A new recording may start immediately after
        // the error becomes visible.
        micSession = self.micSession;
        self.micSession = nil;
        stream = self.stream;
        self.stream = nil;
        writer = self.writer;
        self.writer = nil;
        self.videoInput = nil;
        self.systemAudioInput = nil;
        self.micInput = nil;
        self.adaptor = nil;
    }

    [micSession stopRunning];
    if (stream) {
        [stream stopCaptureWithCompletionHandler:^(NSError *error) {
            (void)error;
        }];
    }
    if (writer.status == AVAssetWriterStatusWriting) {
        [writer cancelWriting];
    }
}

- (NSString *)snapshotJSON {
    NSMutableDictionary *snapshot = [NSMutableDictionary dictionary];

    @synchronized(self) {
        snapshot[@"state"] = LegendStateName(self.state);
        snapshot[@"frames_appended"] = @(self.framesAppended);
        snapshot[@"frames_dropped"] = @(self.framesDropped);
        snapshot[@"frames_skipped"] = @(self.framesSkipped);
        snapshot[@"audio_frames"] = @(self.audioFrames);
        snapshot[@"path"] = self.path ?: @"";

        NSTimeInterval duration = 0;
        if (self.durationFrozen) {
            duration = self.recordedDuration;
        } else if (self.startedUptime > 0) {
            duration = [NSProcessInfo processInfo].systemUptime - self.startedUptime;
            duration -= self.totalPausedSeconds;
            if (self.paused && self.pauseBeganUptime > 0) {
                duration -= [NSProcessInfo processInfo].systemUptime - self.pauseBeganUptime;
            }
        }
        if (duration < 0) {
            duration = 0;
        }
        snapshot[@"duration_ms"] = @((uint64_t)(duration * 1000.0));

        unsigned long long fileSize = 0;
        if (self.path.length > 0) {
            NSDictionary *attributes = [[NSFileManager defaultManager] attributesOfItemAtPath:self.path error:NULL];
            fileSize = [attributes[NSFileSize] unsignedLongLongValue];
        }
        snapshot[@"file_bytes"] = @(fileSize);
        snapshot[@"encoder"] = self.encoderLabel ?: @"";
        snapshot[@"message"] = self.errorMessage ?: @"";
    }

    NSData *data = [NSJSONSerialization dataWithJSONObject:snapshot options:0 error:NULL];
    if (!data) {
        return @"{}";
    }
    return [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] ?: @"{}";
}

- (void)prepareForFree {
    BOOL active = NO;
    @synchronized(self) {
        active = (self.state == LRStatePreparing || self.state == LRStateRecording ||
                  self.state == LRStatePaused);
    }
    if (active) {
        [self stop];
    }
}

@end

#pragma mark - C ABI

void *legend_recorder_create(void) {
    @autoreleasepool {
        LegendRecorder *recorder = [[LegendRecorder alloc] init];
        return (void *)CFBridgingRetain(recorder);
    }
}

int legend_recorder_start(void *handle,
                          const char *path,
                          uint32_t display_id,
                          uint32_t source_kind,
                          uint64_t window_id,
                          uint32_t region_x,
                          uint32_t region_y,
                          uint32_t region_width,
                          uint32_t region_height,
                          uint32_t width,
                          uint32_t height,
                          uint32_t fps,
                          const char *codec,
                          int hardware_mode,
                          int capture_system_audio,
                          const char *microphone_uid,
                          uint32_t bitrate_bps,
                          int include_cursor,
                          int exclude_legend_windows) {
    if (!handle) {
        return -1;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    NSString *pathString = path ? [NSString stringWithUTF8String:path] : nil;
    NSString *codecString = codec ? [NSString stringWithUTF8String:codec] : nil;
    NSString *microphoneString = microphone_uid ? [NSString stringWithUTF8String:microphone_uid] : nil;
    return [recorder startWithPath:pathString
                           display:display_id
                        sourceKind:source_kind
                          windowID:window_id
                           regionX:region_x
                           regionY:region_y
                       regionWidth:region_width
                      regionHeight:region_height
                             width:width
                            height:height
                               fps:fps
                             codec:codecString
                          hardware:hardware_mode
                       systemAudio:capture_system_audio != 0
                        microphone:microphoneString
                           bitrate:bitrate_bps
                      includeCursor:include_cursor != 0
                   excludeOwnWindows:exclude_legend_windows != 0];
}

void legend_recorder_set_paused(void *handle, int paused) {
    if (!handle) {
        return;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    [recorder setPaused:paused != 0];
}

void legend_recorder_stop(void *handle) {
    if (!handle) {
        return;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    [recorder stop];
}

void legend_recorder_free(void *handle) {
    if (!handle) {
        return;
    }
    @autoreleasepool {
        LegendRecorder *recorder = (__bridge_transfer LegendRecorder *)handle;
        [recorder prepareForFree];
    }
}

char *legend_recorder_snapshot_json(void *handle) {
    if (!handle) {
        return NULL;
    }
    @autoreleasepool {
        LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
        NSString *json = [recorder snapshotJSON];
        if (!json) {
            return NULL;
        }
        return strdup(json.UTF8String);
    }
}