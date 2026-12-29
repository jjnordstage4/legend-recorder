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
#import <Carbon/Carbon.h>
#import <WebKit/WebKit.h>

#import <errno.h>
#import <fcntl.h>
#import <math.h>
#import <spawn.h>
#import <stdlib.h>
#import <string.h>
#import <sys/wait.h>
#import <unistd.h>

extern char **environ;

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

// Translate Legend's hardware modes into a VideoToolbox encoder
// specification. 0 = automatic, 1 = allow hardware, 2 = require hardware
// (GPU), 3 = software only (CPU). For software-only, pin the encoder id of a
// listed software encoder so a hardware encoder is never selected.
static NSDictionary *LegendEncoderSpecification(CMVideoCodecType codec, int hardwareMode) {
    if (hardwareMode == 2) {
        return @{
            (__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: @YES,
        };
    }
    if (hardwareMode == 1) {
        return @{
            (__bridge NSString *)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: @YES,
        };
    }
    if (hardwareMode != 3) {
        return nil;
    }

    NSMutableDictionary *specification = [NSMutableDictionary dictionary];
    specification[(__bridge NSString *)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder] = @NO;
    CFArrayRef encoderList = NULL;
    if (VTCopyVideoEncoderList(NULL, &encoderList) == noErr && encoderList != NULL) {
        NSArray *encoders = CFBridgingRelease(encoderList);
        for (NSDictionary *encoder in encoders) {
            NSNumber *codecType = encoder[(__bridge NSString *)kVTVideoEncoderList_CodecType];
            NSNumber *accelerated = encoder[(__bridge NSString *)kVTVideoEncoderList_IsHardwareAccelerated];
            NSString *encoderID = encoder[(__bridge NSString *)kVTVideoEncoderList_EncoderID];
            if ([codecType unsignedIntValue] == codec && ![accelerated boolValue] && encoderID.length > 0) {
                specification[(__bridge NSString *)kVTVideoEncoderSpecification_EncoderID] = encoderID;
                break;
            }
        }
    }
    return specification;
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

static BOOL LegendCodecIsProRes(NSString *codec) {
    return [codec isEqualToString:@"prores422lt"] ||
           [codec isEqualToString:@"prores422"] ||
           [codec isEqualToString:@"prores422hq"] ||
           [codec isEqualToString:@"prores4444"];
}

static NSArray<NSDictionary *> *LegendEncoders(void) {
    NSMutableArray<NSDictionary *> *result = [NSMutableArray array];

    NSArray<NSDictionary *> *codecs = @[
        @{@"id": @"h264", @"name": @"H.264", @"type": @(kCMVideoCodecType_H264)},
        @{@"id": @"hevc", @"name": @"HEVC", @"type": @(kCMVideoCodecType_HEVC)},
        @{@"id": @"prores422lt", @"name": @"ProRes 422 LT", @"type": @(kCMVideoCodecType_AppleProRes422LT)},
        @{@"id": @"prores422", @"name": @"ProRes 422", @"type": @(kCMVideoCodecType_AppleProRes422)},
        @{@"id": @"prores422hq", @"name": @"ProRes 422 HQ", @"type": @(kCMVideoCodecType_AppleProRes422HQ)},
        @{@"id": @"prores4444", @"name": @"ProRes 4444", @"type": @(kCMVideoCodecType_AppleProRes4444)},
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
        @"H.264 and HEVC write MP4; ProRes 422 LT, 422, 422 HQ, and 4444 write QuickTime MOV with constant quality.",
        @"Legend can hide its own window from display capture; this is on by default.",
        @"Pause removes paused time from the timeline; a short frame gap is possible.",
        @"H.264 uses the GPU hardware encoder when one is present; HEVC uses the CPU software encoder; ProRes uses VideoToolbox's ProRes encoder.",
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
void legend_clipboard_set(const char *text) {
    if (!text) {
        return;
    }
    NSString *string = [NSString stringWithUTF8String:text];
    if (!string) {
        return;
    }
    void (^write)(void) = ^{
        NSPasteboard *pasteboard = [NSPasteboard generalPasteboard];
        [pasteboard clearContents];
        [pasteboard setString:string forType:NSPasteboardTypeString];
    };
    if ([NSThread isMainThread]) {
        write();
    } else {
        dispatch_async(dispatch_get_main_queue(), write);
    }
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

#pragma mark - Live stream encoder

/// Second H.264 encoder for the live output. It consumes the same captured
/// pixel buffers as the recording writer but keeps its own VideoToolbox
/// session, so streaming never blocks or changes the MP4 pipeline.
API_AVAILABLE(macos(12.3))
@interface LegendStreamEncoder : NSObject
@property (nonatomic, assign) VTCompressionSessionRef session;
/// Serializes `VTCompressionSessionEncodeFrame` with session teardown. It is
/// never held by the output callback, so an encoder waiting for a callback to
/// drain cannot deadlock against the callback waiting for the callback lock.
@property (nonatomic, strong) NSLock *encodeLock;
@property (nonatomic, assign) void *sinkContext;
@property (nonatomic, assign) LegendStreamSink sink;
@property (nonatomic, assign) uint32_t width;
@property (nonatomic, assign) uint32_t height;
@property (nonatomic, assign) uint32_t fps;
@property (nonatomic, assign) uint32_t bitrate;
/// Keyframe interval in seconds, kept so a runtime FPS cap change can update
/// the frame-count interval too (a fixed frame count would stretch the
/// interval in wall time when the cap is lowered).
@property (nonatomic, assign) uint32_t keyframeIntervalSeconds;
@property (nonatomic, assign) BOOL forceKeyframe;
@property (nonatomic, assign) BOOL invalidating;
@property (nonatomic, strong) NSData *lastParameterSets;
/// Scales capture frames to the live target size with VideoToolbox's pixel
/// transfer session. Both are created lazily on the encode lock and released
/// during invalidation.
@property (nonatomic, assign) VTPixelTransferSessionRef transferSession;
@property (nonatomic, assign) CVPixelBufferPoolRef scalePool;
@property (nonatomic, assign) BOOL scalerUnavailable;
/// Hand-off rate gate state: next scheduled presentation time and the last
/// accepted presentation time. Frames above the live cap are rejected here on
/// the capture queue before any retain, dispatch, scaling, or encoder work.
@property (nonatomic, assign) CMTime nextHandoffPTS;
@property (nonatomic, assign) CMTime lastHandoffPTS;
@property (nonatomic, assign) BOOL hasNextHandoffPTS;
/// Frames handed to VideoToolbox and not yet returned by its callback. The
/// live path skips a frame when two are already pending so the capture queue,
/// the live encoder backlog, and the recording writer stay small.
@property (nonatomic, assign) int32_t inFlightFrames;
/// Live scaling and encoding run on their own utility-priority serial queue.
/// Lower priority than recording and foreground apps keeps the Mac responsive;
/// the capture callback only hands over the newest accepted frame and returns.
@property (nonatomic, strong) dispatch_queue_t liveQueue;
@property (nonatomic, assign) CVPixelBufferRef pendingPixelBuffer;
@property (nonatomic, assign) CMTime pendingPTS;
@property (nonatomic, assign) BOOL drainScheduled;
@end

static void LegendStreamEncoderOutput(void *outputCallbackRefCon,
                                      void *sourceFrameRefCon,
                                      OSStatus status,
                                      VTEncodeInfoFlags infoFlags,
                                      CMSampleBufferRef sampleBuffer) {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    LegendStreamEncoder *encoder = (__bridge LegendStreamEncoder *)outputCallbackRefCon;
    if (!encoder) {
        return;
    }

    @autoreleasepool {
        // Prepare the sample under the encoder lock, then call the sink after
        // unlocking it. The sink never blocks, but a VideoToolbox property
        // setter (setFpsCap, setAverageBitrate) holds the encode lock while it
        // talks to VideoToolbox; if that call waits for this callback while
        // the callback waits for the encoder lock, every thread deadlocks.
        LegendStreamSink sink = NULL;
        void *context = NULL;
        NSData *parameterSets = nil;
        BOOL sendParameterSets = NO;
        const uint8_t *dataPointer = NULL;
        uint32_t dataLength = 0;
        int64_t ptsUs = 0;
        int64_t dtsUs = 0;
        int keyframe = 0;
        NSMutableData *fallback = nil;

        @synchronized(encoder) {
            if (encoder.inFlightFrames > 0) {
                encoder.inFlightFrames -= 1;
            }
            sink = encoder.sink;
            context = encoder.sinkContext;
            if (status != noErr || !sampleBuffer || !sink || !context) {
                return;
            }

            CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sampleBuffer);
            if (format && CMFormatDescriptionGetMediaSubType(format) == kCMVideoCodecType_H264) {
                size_t spsLength = 0;
                size_t ppsLength = 0;
                size_t parameterSetCount = 0;
                const uint8_t *sps = NULL;
                const uint8_t *pps = NULL;
                OSStatus spsStatus = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, 0, &sps, &spsLength, &parameterSetCount, NULL);
                OSStatus ppsStatus = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    format, 1, &pps, &ppsLength, &parameterSetCount, NULL);
                if (spsStatus == noErr && ppsStatus == noErr && sps && pps &&
                    spsLength > 0 && ppsLength > 0 &&
                    spsLength <= UINT16_MAX && ppsLength <= UINT16_MAX) {
                    NSMutableData *sets =
                        [NSMutableData dataWithCapacity:4 + spsLength + ppsLength];
                    uint8_t header[2];
                    header[0] = (uint8_t)(spsLength >> 8);
                    header[1] = (uint8_t)(spsLength & 0xFF);
                    [sets appendBytes:header length:2];
                    [sets appendBytes:sps length:spsLength];
                    header[0] = (uint8_t)(ppsLength >> 8);
                    header[1] = (uint8_t)(ppsLength & 0xFF);
                    [sets appendBytes:header length:2];
                    [sets appendBytes:pps length:ppsLength];
                    if (!encoder.lastParameterSets ||
                        ![encoder.lastParameterSets isEqualToData:sets]) {
                        encoder.lastParameterSets = [sets copy];
                        parameterSets = [sets copy];
                        sendParameterSets = YES;
                    }
                }
            }

            CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sampleBuffer);
            if (block) {
                size_t length = CMBlockBufferGetDataLength(block);
                if (length > 0 && length <= UINT32_MAX) {
                    // Use VideoToolbox's block buffer directly when it is
                    // contiguous; the sink copies the bytes synchronously
                    // before this callback returns. Only fall back to a copy
                    // for a fragmented buffer.
                    size_t contiguous = 0;
                    size_t total = 0;
                    char *pointer = NULL;
                    if (CMBlockBufferGetDataPointer(block, 0, &contiguous, &total, &pointer) != noErr ||
                        !pointer || contiguous < length) {
                        fallback = [NSMutableData dataWithLength:length];
                        if (!fallback ||
                            CMBlockBufferCopyDataBytes(block, 0, length, fallback.mutableBytes) != noErr) {
                            return;
                        }
                        pointer = fallback.mutableBytes;
                    }

                    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
                    CMTime dts = CMSampleBufferGetDecodeTimeStamp(sampleBuffer);
                    if (!CMTIME_IS_VALID(dts)) {
                        dts = pts;
                    }
                    ptsUs = CMTIME_IS_VALID(pts)
                        ? (int64_t)llround(CMTimeGetSeconds(pts) * 1000000.0)
                        : 0;
                    dtsUs = CMTIME_IS_VALID(dts)
                        ? (int64_t)llround(CMTimeGetSeconds(dts) * 1000000.0)
                        : ptsUs;
                    keyframe = !CMGetAttachment(sampleBuffer, kCMSampleAttachmentKey_NotSync, NULL) ? 1 : 0;
                    dataPointer = (const uint8_t *)pointer;
                    dataLength = (uint32_t)length;
                }
            }
        }

        if (sendParameterSets && parameterSets.length > 0) {
            sink(context, 0, parameterSets.bytes, (uint32_t)parameterSets.length, 0, 0, 0);
        }
        if (dataPointer && dataLength > 0) {
            sink(context, 1, dataPointer, dataLength, ptsUs, dtsUs, keyframe);
        }
        // Keep the copy alive until the sink has read it.
        (void)fallback;
    }
}

@implementation LegendStreamEncoder

- (instancetype)initWithWidth:(uint32_t)width
                       height:(uint32_t)height
                          fps:(uint32_t)fps
                      bitrate:(uint32_t)bitrate
            keyframeInterval:(uint32_t)keyframeIntervalSecs
                     hardware:(int)hardwareMode
                      context:(void *)context
                         sink:(LegendStreamSink)sink {
    self = [super init];
    if (!self) {
        return nil;
    }
    _width = width;
    _height = height;
    _fps = fps;
    _bitrate = bitrate;
    _keyframeIntervalSeconds = MAX(keyframeIntervalSecs, 1u);
    _sinkContext = context;
    _sink = sink;
    _nextHandoffPTS = kCMTimeInvalid;
    _lastHandoffPTS = kCMTimeInvalid;
    _pendingPTS = kCMTimeInvalid;
    _encodeLock = [[NSLock alloc] init];
    dispatch_queue_attr_t attributes = dispatch_queue_attr_make_with_qos_class(
        DISPATCH_QUEUE_SERIAL, QOS_CLASS_UTILITY, 0);
    _liveQueue = dispatch_queue_create("so.legend.live-encode", attributes);

    NSDictionary *specification = LegendEncoderSpecification(kCMVideoCodecType_H264, hardwareMode);

    VTCompressionSessionRef session = NULL;
    OSStatus status = VTCompressionSessionCreate(kCFAllocatorDefault,
                                                 (int32_t)width,
                                                 (int32_t)height,
                                                 kCMVideoCodecType_H264,
                                                 (__bridge CFDictionaryRef)specification,
                                                 NULL,
                                                 NULL,
                                                 LegendStreamEncoderOutput,
                                                 (__bridge void *)self,
                                                 &session);
    if (status != noErr || session == NULL) {
        if (getenv("LEGEND_DEBUG")) {
            fprintf(stderr, "legend: live encoder could not be created (%d)\n", (int)status);
        }
        return nil;
    }
    _session = session;

    VTSessionSetProperty(session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
    VTSessionSetProperty(session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
    VTSessionSetProperty(session,
                         kVTCompressionPropertyKey_ProfileLevel,
                         kVTProfileLevel_H264_High_AutoLevel);
    VTSessionSetProperty(session,
                         kVTCompressionPropertyKey_AverageBitRate,
                         (__bridge CFNumberRef)@(bitrate));
    VTSessionSetProperty(session,
                         kVTCompressionPropertyKey_ExpectedFrameRate,
                         (__bridge CFNumberRef)@(fps));
    uint32_t keyframeFrames = MAX(fps, 1u) * MAX(keyframeIntervalSecs, 1u);
    VTSessionSetProperty(session,
                         kVTCompressionPropertyKey_MaxKeyFrameInterval,
                         (__bridge CFNumberRef)@(keyframeFrames));
    // Low-impact mode appends frames only when the screen changes, so count
    // alone cannot keep a 2-second keyframe interval in wall time.
    VTSessionSetProperty(session,
                         kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                         (__bridge CFNumberRef)@(MAX(keyframeIntervalSecs, 1u)));
    // Live encoding favors low delay and low load over the last bit of
    // compression efficiency.
    VTSessionSetProperty(session,
                         kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
                         kCFBooleanTrue);
    // Cap bursts to roughly 1.5 times the average bitrate over one second.
    uint64_t rateLimitBytes = (uint64_t)bitrate * 3 / 16;
    NSArray *rateLimits = @[@(rateLimitBytes), @1];
    VTSessionSetProperty(session,
                         kVTCompressionPropertyKey_DataRateLimits,
                         (__bridge CFArrayRef)rateLimits);
    VTCompressionSessionPrepareToEncodeFrames(session);
    return self;
}

- (void)dealloc {
    CVPixelBufferRelease(_pendingPixelBuffer);
    _pendingPixelBuffer = NULL;
    [_encodeLock lock];
    VTCompressionSessionRef session = _session;
    _session = NULL;
    if (session) {
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
    }
    if (_transferSession) {
        VTPixelTransferSessionInvalidate(_transferSession);
        CFRelease(_transferSession);
        _transferSession = NULL;
    }
    if (_scalePool) {
        CVPixelBufferPoolRelease(_scalePool);
        _scalePool = NULL;
    }
    [_encodeLock unlock];
}

/// Create the scaler and pixel-buffer pool once. Called on the encode lock.
- (BOOL)prepareScalerForPixelBuffer:(CVPixelBufferRef)pixelBuffer {
    if (_transferSession && _scalePool) {
        return YES;
    }
    if (_scalerUnavailable) {
        return NO;
    }
    if (_transferSession) {
        VTPixelTransferSessionInvalidate(_transferSession);
        CFRelease(_transferSession);
        _transferSession = NULL;
    }
    if (_scalePool) {
        CVPixelBufferPoolRelease(_scalePool);
        _scalePool = NULL;
    }
    OSType format = CVPixelBufferGetPixelFormatType(pixelBuffer);
    OSStatus status = VTPixelTransferSessionCreate(kCFAllocatorDefault, &_transferSession);
    if (status != noErr || !_transferSession) {
        _scalerUnavailable = YES;
        return NO;
    }
    VTSessionSetProperty(_transferSession,
                         kVTPixelTransferPropertyKey_ScalingMode,
                         kVTScalingMode_Letterbox);
    NSDictionary *attributes = @{
        (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(format),
        (__bridge NSString *)kCVPixelBufferWidthKey: @(_width),
        (__bridge NSString *)kCVPixelBufferHeightKey: @(_height),
        (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{},
    };
    CVReturn result = CVPixelBufferPoolCreate(kCFAllocatorDefault,
                                              NULL,
                                              (__bridge CFDictionaryRef)attributes,
                                              &_scalePool);
    if (result != kCVReturnSuccess || !_scalePool) {
        VTPixelTransferSessionInvalidate(_transferSession);
        CFRelease(_transferSession);
        _transferSession = NULL;
        _scalerUnavailable = YES;
        return NO;
    }
    return YES;
}

/// Change the live average bitrate while encoding. Locked against frame
/// submission and session teardown.
- (BOOL)setAverageBitrate:(uint32_t)bitrate {
    if (bitrate < 200000 || bitrate > 200000000) {
        return NO;
    }
    [_encodeLock lock];
    VTCompressionSessionRef session = NULL;
    @synchronized(self) {
        session = _session;
        if (session) {
            _bitrate = bitrate;
        }
    }
    if (session) {
        // Drain in-flight frames before changing a session property.
        // Changing properties while VideoToolbox has frames in flight can
        // lock its encoder pipeline (the callback queue and compression queue
        // wait on each other, and the app freezes). CompleteFrames waits for
        // queued callbacks to finish; they only need `@synchronized(self)`,
        // which is free here.
        VTCompressionSessionCompleteFrames(session, kCMTimeZero);
        VTSessionSetProperty(session,
                             kVTCompressionPropertyKey_AverageBitRate,
                             (__bridge CFNumberRef)@(bitrate));
        uint64_t rateLimitBytes = (uint64_t)bitrate * 3 / 16;
        NSArray *rateLimits = @[@(rateLimitBytes), @1];
        VTSessionSetProperty(session,
                             kVTCompressionPropertyKey_DataRateLimits,
                             (__bridge CFArrayRef)rateLimits);
    }
    [_encodeLock unlock];
    return session != NULL;
}

/// Change the live frame-rate cap while encoding (system-load balancing).
/// Locked against frame submission and teardown. Lowering the cap restarts
/// the cadence after the last accepted frame, so it takes effect at once.
- (BOOL)setFpsCap:(uint32_t)fps {
    if (fps < 5 || fps > 60) {
        return NO;
    }
    // VideoToolbox property setters run under the encode lock only. Never
    // hold `@synchronized(self)` across a VideoToolbox call: the output
    // callback needs `@synchronized(self)`, and VideoToolbox can wait for the
    // callback inside a property setter (this froze the app while live).
    [_encodeLock lock];
    VTCompressionSessionRef session = NULL;
    BOOL changed = NO;
    BOOL valid = NO;
    uint32_t keyframeFrames = 0;
    @synchronized(self) {
        session = _session;
        if (session && !_invalidating) {
            valid = YES;
            if (_fps != fps) {
                _fps = fps;
                if (CMTIME_IS_VALID(_lastHandoffPTS)) {
                    _nextHandoffPTS = CMTimeAdd(_lastHandoffPTS, CMTimeMake(1, (int32_t)fps));
                    _hasNextHandoffPTS = YES;
                } else {
                    _hasNextHandoffPTS = NO;
                }
                // Keep the keyframe interval at the configured wall time instead
                // of stretching it to the old frame count at the lower rate.
                keyframeFrames = MAX(fps, 1u) * MAX(_keyframeIntervalSeconds, 1u);
                changed = YES;
            }
        }
    }
    if (!valid) {
        [_encodeLock unlock];
        return NO;
    }
    if (changed) {
        // See setAverageBitrate: drain frames before the property change so
        // VideoToolbox never mixes an in-flight encode with new properties.
        VTCompressionSessionCompleteFrames(session, kCMTimeZero);
        VTSessionSetProperty(session,
                             kVTCompressionPropertyKey_MaxKeyFrameInterval,
                             (__bridge CFNumberRef)@(keyframeFrames));
        VTSessionSetProperty(session,
                             kVTCompressionPropertyKey_ExpectedFrameRate,
                             (__bridge CFNumberRef)@(fps));
    }
    [_encodeLock unlock];
    return YES;
}

/// Called on the capture pacer/callback thread. Reject frames above the live
/// cadence before retaining or dispatching them, keep only the newest accepted
/// picture, and return at once; the utility queue scales and encodes it.
- (void)encodePixelBuffer:(CVPixelBufferRef)pixelBuffer atPTS:(CMTime)pts {
    if (!pixelBuffer || !CMTIME_IS_VALID(pts)) {
        return;
    }
    BOOL schedule = NO;
    @synchronized(self) {
        if (!_session || _invalidating || !_sink) {
            return;
        }
        CMTime interval = CMTimeMake(1, (int32_t)MAX(_fps, 1u));
        if (!_forceKeyframe) {
            if (_hasNextHandoffPTS) {
                CMTime tolerance = CMTimeMultiplyByFloat64(interval, 0.15);
                CMTime minGap = CMTimeMultiplyByFloat64(interval, 0.72);
                CMTime earliest = CMTimeSubtract(_nextHandoffPTS, tolerance);
                CMTime sinceLast = CMTimeSubtract(pts, _lastHandoffPTS);
                if (CMTimeCompare(pts, earliest) < 0 ||
                    CMTimeCompare(sinceLast, minGap) < 0) {
                    return;
                }
            }
            if (_hasNextHandoffPTS) {
                CMTime advanced = CMTimeAdd(_nextHandoffPTS, interval);
                CMTime floor = CMTimeAdd(pts, CMTimeMultiplyByFloat64(interval, 0.72));
                if (CMTimeCompare(pts, advanced) > 0) {
                    _nextHandoffPTS = floor;
                } else {
                    _nextHandoffPTS = CMTimeCompare(advanced, floor) > 0 ? advanced : floor;
                }
            } else {
                _nextHandoffPTS = CMTimeAdd(pts, interval);
                _hasNextHandoffPTS = YES;
            }
            _lastHandoffPTS = pts;
        } else {
            // A keyframe request bypasses the cadence gate so a reconnect or
            // a fresh publish restarts at once. The cadence starts again here.
            _nextHandoffPTS = CMTimeAdd(pts, interval);
            _lastHandoffPTS = pts;
            _hasNextHandoffPTS = YES;
        }
        CVPixelBufferRetain(pixelBuffer);
        CVPixelBufferRelease(_pendingPixelBuffer);
        _pendingPixelBuffer = pixelBuffer;
        _pendingPTS = pts;
        if (!_drainScheduled) {
            _drainScheduled = YES;
            schedule = YES;
        }
    }
    if (schedule) {
        dispatch_async(self.liveQueue, ^{
            [self drainPendingFrames];
        });
    }
}

- (void)drainPendingFrames {
    for (;;) {
        CVPixelBufferRef pixelBuffer = NULL;
        CMTime pts = kCMTimeInvalid;
        @synchronized(self) {
            if (_invalidating || !_session || !_sink) {
                CVPixelBufferRelease(_pendingPixelBuffer);
                _pendingPixelBuffer = NULL;
                _drainScheduled = NO;
                return;
            }
            if (!_pendingPixelBuffer) {
                _drainScheduled = NO;
                return;
            }
            pixelBuffer = _pendingPixelBuffer;
            _pendingPixelBuffer = NULL;
            pts = _pendingPTS;
        }
        [self encodeNow:pixelBuffer atPTS:pts];
        CVPixelBufferRelease(pixelBuffer);
    }
}

/// Scale to the live target and submit to VideoToolbox on the live queue.
- (void)encodeNow:(CVPixelBufferRef)pixelBuffer atPTS:(CMTime)pts {
    // Do not hold `@synchronized(self)` across VTCompressionSessionEncodeFrame.
    // VideoToolbox can wait for the output callback while encoding, and that
    // callback needs `@synchronized(self)`; holding it here deadlocks the
    // capture queue, the status poll, and the live session all at once.
    [_encodeLock lock];
    VTCompressionSessionRef session = NULL;
    @synchronized(self) {
        if (!_session || _invalidating || !_sink) {
            [_encodeLock unlock];
            return;
        }
        session = _session;
        // The hand-off gate already accepted this frame at the live cadence.
        // Never let live encoding build a backlog or keep many capture frames
        // alive; the newest frame is more useful than an old one.
        if (_inFlightFrames >= 2) {
            [_encodeLock unlock];
            return;
        }
    }

    CVPixelBufferRef encodeBuffer = pixelBuffer;
    CVPixelBufferRef scaled = NULL;
    size_t sourceWidth = CVPixelBufferGetWidth(pixelBuffer);
    size_t sourceHeight = CVPixelBufferGetHeight(pixelBuffer);
    if ((uint32_t)sourceWidth != _width || (uint32_t)sourceHeight != _height) {
        if (![self prepareScalerForPixelBuffer:pixelBuffer]) {
            [_encodeLock unlock];
            return;
        }
        NSDictionary *aux = @{
            (__bridge NSString *)kCVPixelBufferPoolAllocationThresholdKey: @4,
        };
        CVReturn allocated = CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(
            kCFAllocatorDefault, _scalePool, (__bridge CFDictionaryRef)aux, &scaled);
        if (allocated != kCVReturnSuccess || !scaled) {
            [_encodeLock unlock];
            return;
        }
        OSStatus transfer = VTPixelTransferSessionTransferImage(_transferSession,
                                                                pixelBuffer,
                                                                scaled);
        if (transfer != noErr) {
            CVPixelBufferRelease(scaled);
            if (getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: live scaler rejected a frame (%d)\n", (int)transfer);
            }
            [_encodeLock unlock];
            return;
        }
        encodeBuffer = scaled;
    }

    NSDictionary *frameProperties = nil;
    @synchronized(self) {
        if (_forceKeyframe) {
            _forceKeyframe = NO;
            frameProperties = @{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES};
        }
        _inFlightFrames += 1;
    }
    OSStatus status = VTCompressionSessionEncodeFrame(session,
                                                      encodeBuffer,
                                                      pts,
                                                      kCMTimeInvalid,
                                                      (__bridge CFDictionaryRef)frameProperties,
                                                      NULL,
                                                      NULL);
    if (scaled) {
        CVPixelBufferRelease(scaled);
    }
    if (status != noErr) {
        @synchronized(self) {
            if (_inFlightFrames > 0) {
                _inFlightFrames -= 1;
            }
        }
        if (getenv("LEGEND_DEBUG")) {
            fprintf(stderr, "legend: live encoder rejected a frame (%d)\n", (int)status);
        }
    }
    [_encodeLock unlock];
}

- (void)requestKeyframe {
    @synchronized(self) {
        if (_session) {
            _forceKeyframe = YES;
        }
    }
}

/// Stop delivering samples. After this returns the sink is never called again.
- (void)invalidate {
    @synchronized(self) {
        _sink = NULL;
        _sinkContext = NULL;
        _invalidating = YES;
        CVPixelBufferRelease(_pendingPixelBuffer);
        _pendingPixelBuffer = NULL;
    }
    // Wait for any in-flight encode call, then tear the session down. The
    // output callback only takes `@synchronized(self)`, which is already free,
    // so CompleteFrames can drain queued callbacks without a lock cycle.
    [_encodeLock lock];
    VTCompressionSessionRef session = _session;
    _session = NULL;
    if (session) {
        VTCompressionSessionCompleteFrames(session, kCMTimeZero);
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
    }
    if (_transferSession) {
        VTPixelTransferSessionInvalidate(_transferSession);
        CFRelease(_transferSession);
        _transferSession = NULL;
    }
    if (_scalePool) {
        CVPixelBufferPoolRelease(_scalePool);
        _scalePool = NULL;
    }
    @synchronized(self) {
        _inFlightFrames = 0;
        _hasNextHandoffPTS = NO;
        _nextHandoffPTS = kCMTimeInvalid;
        _lastHandoffPTS = kCMTimeInvalid;
        _forceKeyframe = NO;
        _drainScheduled = NO;
    }
    [_encodeLock unlock];
}

@end

#pragma mark - Live stream audio

/// Per-input conversion state for one audio source (system mix or microphone).
API_AVAILABLE(macos(12.3))
@interface LegendAudioSourceState : NSObject
@property (nonatomic, strong) AVAudioConverter *converter;
@property (nonatomic, strong) AVAudioFormat *inputFormat;
@property (nonatomic, strong) NSData *formatKey;
/// Absolute 48 kHz frame index one past the last sample supplied. INT64_MIN
/// means this source has not delivered audio in this session yet.
@property (nonatomic, assign) int64_t dataThrough;
/// Expected absolute frame index of the next converted sample. INT64_MIN
/// until the first sample is converted.
@property (nonatomic, assign) int64_t nextFrame;
@property (nonatomic, assign) NSTimeInterval lastIngest;
@end

@implementation LegendAudioSourceState
- (instancetype)init {
    self = [super init];
    if (self) {
        _dataThrough = INT64_MIN;
        _nextFrame = INT64_MIN;
    }
    return self;
}
@end

/// Mixes system audio and microphone PCM into one 48 kHz stereo AAC-LC
/// program track for the live stream. The MP4 audio tracks are untouched.
/// All state is guarded by `@synchronized(self)`; invalidate() clears the sink
/// under the same lock, so no callback can run after it returns.
API_AVAILABLE(macos(12.3))
@interface LegendStreamAudio : NSObject
@property (nonatomic, assign) void *sinkContext;
@property (nonatomic, assign) LegendStreamSink sink;
@property (nonatomic, assign) BOOL invalidating;
@property (nonatomic, assign) uint32_t bitrate;
@property (nonatomic, strong) AVAudioFormat *pcmFormat;
@property (nonatomic, strong) AVAudioFormat *aacFormat;
@property (nonatomic, strong) AVAudioConverter *encoder;
@property (nonatomic, assign) NSInteger maximumPacketSize;
@property (nonatomic, strong) LegendAudioSourceState *systemSource;
@property (nonatomic, strong) LegendAudioSourceState *micSource;
/// Interleaved stereo Float32 samples covering absolute frames starting at
/// `mixStart`. Consumed frames are trimmed after every emitted AAC block.
@property (nonatomic, strong) NSMutableData *mixBuffer;
@property (nonatomic, assign) int64_t mixStart;
/// Absolute 48 kHz frame index of the next AAC block to encode.
@property (nonatomic, assign) int64_t outFrame;
@property (nonatomic, assign) BOOL originSet;
@property (nonatomic, assign) double originSeconds;
/// Resampling, mixing, and AAC encoding run on a utility-priority serial queue
/// so the capture, MP4 audio, and foreground apps never wait for live audio.
@property (nonatomic, strong) dispatch_queue_t ingestQueue;
@end

@implementation LegendStreamAudio

- (instancetype)initWithBitrate:(uint32_t)bitrate
                        context:(void *)context
                           sink:(LegendStreamSink)sink {
    self = [super init];
    if (!self) {
        return nil;
    }
    if (!sink || !context || bitrate < 32000 || bitrate > 320000) {
        return nil;
    }
    _sinkContext = context;
    _sink = sink;
    _bitrate = bitrate;
    _pcmFormat = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32
                                                   sampleRate:48000.0
                                                     channels:2
                                                  interleaved:NO];
    _aacFormat = [[AVAudioFormat alloc] initWithSettings:@{
        AVFormatIDKey: @(kAudioFormatMPEG4AAC),
        AVSampleRateKey: @48000.0,
        AVNumberOfChannelsKey: @2,
        AVEncoderBitRateKey: @(bitrate),
    }];
    if (!_pcmFormat || !_aacFormat) {
        return nil;
    }
    _encoder = [[AVAudioConverter alloc] initFromFormat:_pcmFormat toFormat:_aacFormat];
    if (!_encoder) {
        return nil;
    }
    _encoder.bitRate = (NSInteger)bitrate;
    _maximumPacketSize = MAX((NSInteger)1024, _encoder.maximumOutputPacketSize);
    _systemSource = [[LegendAudioSourceState alloc] init];
    _micSource = [[LegendAudioSourceState alloc] init];
    _mixBuffer = [NSMutableData data];
    dispatch_queue_attr_t attributes = dispatch_queue_attr_make_with_qos_class(
        DISPATCH_QUEUE_SERIAL, QOS_CLASS_UTILITY, 0);
    _ingestQueue = dispatch_queue_create("so.legend.live-audio", attributes);

    // Fixed AAC-LC, 48 kHz, stereo AudioSpecificConfig. The Rust session
    // prepends this to the first audio tag of every publish connection.
    const uint8_t asc[2] = {0x11, 0x90};
    sink(context, 2, asc, sizeof(asc), 0, 0, 0);
    return self;
}

- (void)trimMixLocked {
    if (_outFrame <= _mixStart) {
        return;
    }
    int64_t frames = (int64_t)(_mixBuffer.length / (2 * sizeof(float)));
    int64_t drop = _outFrame - _mixStart;
    if (drop >= frames || frames == 0) {
        _mixBuffer.length = 0;
        _mixStart = _outFrame;
        return;
    }
    NSUInteger bytes = (NSUInteger)drop * 2 * sizeof(float);
    uint8_t *storage = (uint8_t *)_mixBuffer.mutableBytes;
    memmove(storage, storage + bytes, _mixBuffer.length - bytes);
    _mixBuffer.length -= bytes;
    _mixStart += drop;
}

/// Encode one 1024-frame block at `_outFrame` and emit it as a raw AAC access
/// unit (kind 3). Missing samples are silence; the two sources are summed and
/// clamped to the valid PCM range.
- (void)encodeBlockLocked {
    AVAudioPCMBuffer *pcm = [[AVAudioPCMBuffer alloc] initWithPCMFormat:_pcmFormat frameCapacity:1024];
    if (!pcm) {
        return;
    }
    pcm.frameLength = 1024;
    float *left = pcm.floatChannelData[0];
    float *right = pcm.floatChannelData[1];
    int64_t frames = (int64_t)(_mixBuffer.length / (2 * sizeof(float)));
    const float *mix = (const float *)_mixBuffer.bytes;
    for (int64_t i = 0; i < 1024; i++) {
        int64_t frame = _outFrame + i - _mixStart;
        float l = 0.0f;
        float r = 0.0f;
        if (mix && frame >= 0 && frame < frames) {
            l = mix[frame * 2];
            r = mix[frame * 2 + 1];
        }
        left[i] = fminf(1.0f, fmaxf(-1.0f, l));
        right[i] = fminf(1.0f, fmaxf(-1.0f, r));
    }

    AVAudioCompressedBuffer *output =
        [[AVAudioCompressedBuffer alloc] initWithFormat:_aacFormat
                                          packetCapacity:1
                                       maximumPacketSize:_maximumPacketSize];
    if (!output) {
        return;
    }
    __block BOOL supplied = NO;
    NSError *error = nil;
    AVAudioConverterOutputStatus status =
        [_encoder convertToBuffer:output
                            error:&error
                 withInputFromBlock:^AVAudioBuffer *(AVAudioPacketCount inNumberOfPackets,
                                                     AVAudioConverterInputStatus *outStatus) {
                     if (supplied) {
                         *outStatus = AVAudioConverterInputStatus_NoDataNow;
                         return nil;
                     }
                     supplied = YES;
                     *outStatus = AVAudioConverterInputStatus_HaveData;
                     return pcm;
                 }];
    if (status == AVAudioConverterOutputStatus_Error) {
        if (getenv("LEGEND_DEBUG")) {
            fprintf(stderr, "legend: live AAC encoder failed: %s\n",
                    (error.localizedDescription ?: @"unknown").UTF8String);
        }
        return;
    }
    AVAudioPacketCount packets = output.packetCount;
    if (packets == 0) {
        // Encoder priming: the input was consumed and will appear with a later
        // block. Timestamps follow the current outFrame.
        return;
    }
    int64_t basePtsUs = (int64_t)llround(_originSeconds * 1000000.0) +
                        (int64_t)llround((double)_outFrame * 1000000.0 / 48000.0);
    const uint8_t *data = (const uint8_t *)output.data;
    AudioStreamPacketDescription *descriptions = output.packetDescriptions;
    if (!data || !_sink || !_sinkContext) {
        return;
    }
    for (AVAudioPacketCount index = 0; index < packets && index < 1; index++) {
        NSUInteger offset = descriptions ? (NSUInteger)descriptions[index].mStartOffset : 0;
        UInt32 size = descriptions ? descriptions[index].mDataByteSize : output.byteLength;
        if (offset + size > output.byteLength || size == 0) {
            continue;
        }
        int64_t ptsUs = basePtsUs + (int64_t)index * 1024 * 1000000 / 48000;
        _sink(_sinkContext, 3, data + offset, size, ptsUs, ptsUs, 0);
    }
}

/// Emit every complete 1024-frame block that all active sources have supplied.
/// A source with no data for 250 ms is treated as stalled (silence) so one
/// failed input cannot stop the other. When every source is stalled, nothing
/// is emitted, so a pause does not create unbounded silence.
- (void)encodeReadyLocked {
    NSTimeInterval now = [NSProcessInfo processInfo].systemUptime;
    for (;;) {
        int64_t blockEnd = _outFrame + 1024;
        BOOL ready = YES;
        BOOL anyFreshCoverage = NO;
        LegendAudioSourceState *sources[2] = {_systemSource, _micSource};
        for (int index = 0; index < 2; index++) {
            LegendAudioSourceState *source = sources[index];
            if (!source || source.dataThrough == INT64_MIN) {
                continue;
            }
            BOOL fresh = (now - source.lastIngest) < 0.25;
            if (source.dataThrough >= blockEnd) {
                if (fresh) {
                    anyFreshCoverage = YES;
                }
            } else if (fresh) {
                ready = NO;
                break;
            }
        }
        if (!ready || !anyFreshCoverage) {
            break;
        }
        [self encodeBlockLocked];
        _outFrame = blockEnd;
        [self trimMixLocked];
    }
}

- (void)ingestSampleBuffer:(CMSampleBufferRef)sampleBuffer sourceIndex:(NSInteger)sourceIndex {
    if (!sampleBuffer) {
        return;
    }
    @synchronized(self) {
        if (_invalidating || !_sink || !_sinkContext) {
            return;
        }
    }
    CFRetain(sampleBuffer);
    dispatch_async(self.ingestQueue, ^{
        [self ingestNow:sampleBuffer sourceIndex:sourceIndex];
        CFRelease(sampleBuffer);
    });
}

- (void)ingestNow:(CMSampleBufferRef)sampleBuffer sourceIndex:(NSInteger)sourceIndex {
    if (!sampleBuffer) {
        return;
    }
    @synchronized(self) {
        if (_invalidating || !_sink || !_sinkContext) {
            return;
        }
        CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sampleBuffer);
        if (!format || CMFormatDescriptionGetMediaType(format) != kCMMediaType_Audio) {
            return;
        }
        const AudioStreamBasicDescription *asbd =
            CMAudioFormatDescriptionGetStreamBasicDescription(format);
        CMItemCount sampleCount = CMSampleBufferGetNumSamples(sampleBuffer);
        if (!asbd || asbd->mSampleRate <= 0.0 || asbd->mChannelsPerFrame == 0 || sampleCount <= 0) {
            return;
        }
        CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
        if (!CMTIME_IS_VALID(pts)) {
            return;
        }
        double ptsSeconds = CMTimeGetSeconds(pts);
        if (!isfinite(ptsSeconds)) {
            return;
        }

        LegendAudioSourceState *source = sourceIndex == 0 ? _systemSource : _micSource;
        if (!source) {
            return;
        }

        size_t layoutSize = 0;
        const AudioChannelLayout *layout =
            CMAudioFormatDescriptionGetChannelLayout(format, &layoutSize);
        uint32_t layoutTag = 0;
        if (layout && layoutSize >= sizeof(AudioChannelLayout)) {
            layoutTag = layout->mChannelLayoutTag;
        }
        NSMutableData *formatKey = [NSMutableData dataWithBytes:asbd length:sizeof(*asbd)];
        [formatKey appendBytes:&layoutTag length:sizeof(layoutTag)];
        if (!source.converter || !source.inputFormat || ![source.formatKey isEqualToData:formatKey]) {
            AVAudioFormat *inputFormat = [[AVAudioFormat alloc] initWithStreamDescription:asbd];
            if (!inputFormat) {
                return;
            }
            AVAudioConverter *converter = [[AVAudioConverter alloc] initFromFormat:inputFormat
                                                                          toFormat:_pcmFormat];
            if (!converter) {
                if (getenv("LEGEND_DEBUG")) {
                    fprintf(stderr, "legend: live audio converter unavailable (%u Hz, %u ch)\n",
                            (unsigned)asbd->mSampleRate, (unsigned)asbd->mChannelsPerFrame);
                }
                return;
            }
            source.inputFormat = inputFormat;
            source.converter = converter;
            source.formatKey = formatKey;
        }
        AVAudioConverter *converter = source.converter;
        AVAudioFormat *inputFormat = source.inputFormat;

        AVAudioFrameCount inputFrames = (AVAudioFrameCount)MIN(sampleCount, (CMItemCount)UINT32_MAX);
        AVAudioPCMBuffer *input = [[AVAudioPCMBuffer alloc] initWithPCMFormat:inputFormat
                                                               frameCapacity:inputFrames];
        if (!input) {
            return;
        }
        input.frameLength = inputFrames;

        // Ask CoreMedia for the exact AudioBufferList size first. Passing a
        // larger buffer can still return ArrayTooSmall on some sample buffers.
        size_t needed = 0;
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            &needed,
            NULL,
            0,
            NULL,
            NULL,
            kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            NULL);
        if (needed < sizeof(AudioBufferList)) {
            needed = sizeof(AudioBufferList) + sizeof(AudioBuffer) * 8;
        }
        AudioBufferList *abl = (AudioBufferList *)calloc(1, needed);
        if (!abl) {
            return;
        }
        CMBlockBufferRef block = NULL;
        OSStatus copyStatus = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            NULL,
            abl,
            needed,
            kCFAllocatorDefault,
            kCFAllocatorDefault,
            kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            &block);
        if (copyStatus != noErr) {
            if (getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: live audio buffer list failed (%d) size=%zu\n",
                        (int)copyStatus, needed);
            }
            free(abl);
            if (block) {
                CFRelease(block);
            }
            return;
        }
        AudioBufferList *destination = input.mutableAudioBufferList;
        UInt32 bufferCount = MIN(abl->mNumberBuffers, destination->mNumberBuffers);
        for (UInt32 index = 0; index < bufferCount; index++) {
            UInt32 bytes = MIN(abl->mBuffers[index].mDataByteSize, destination->mBuffers[index].mDataByteSize);
            if (abl->mBuffers[index].mData && destination->mBuffers[index].mData && bytes > 0) {
                memcpy(destination->mBuffers[index].mData, abl->mBuffers[index].mData, bytes);
            }
        }
        if (block) {
            CFRelease(block);
        }
        free(abl);

        AVAudioFrameCount capacity =
            (AVAudioFrameCount)ceil((double)inputFrames * 48000.0 / asbd->mSampleRate) + 256;
        AVAudioPCMBuffer *converted = [[AVAudioPCMBuffer alloc] initWithPCMFormat:_pcmFormat
                                                                    frameCapacity:capacity];
        if (!converted) {
            return;
        }
        __block BOOL supplied = NO;
        NSError *convertError = nil;
        AVAudioConverterOutputStatus convertStatus =
            [converter convertToBuffer:converted
                                 error:&convertError
                      withInputFromBlock:^AVAudioBuffer *(AVAudioPacketCount inNumberOfPackets,
                                                          AVAudioConverterInputStatus *outStatus) {
                          if (supplied) {
                              *outStatus = AVAudioConverterInputStatus_NoDataNow;
                              return nil;
                          }
                          supplied = YES;
                          *outStatus = AVAudioConverterInputStatus_HaveData;
                          return input;
                      }];
        if (convertStatus == AVAudioConverterOutputStatus_Error) {
            if (getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: live audio conversion failed: %s\n",
                        (convertError.localizedDescription ?: @"unknown").UTF8String);
            }
            [converter reset];
            source.nextFrame = INT64_MIN;
            return;
        }
        int64_t frames = (int64_t)converted.frameLength;

        if (!_originSet) {
            _originSeconds = ptsSeconds;
            _originSet = YES;
            _outFrame = 0;
            _mixStart = 0;
            _mixBuffer.length = 0;
        }
        int64_t ptsAbs = (int64_t)llround((ptsSeconds - _originSeconds) * 48000.0);
        int64_t absStart = ptsAbs;
        if (source.nextFrame != INT64_MIN) {
            int64_t drift = ptsAbs - source.nextFrame;
            if (drift > 4800 || drift < -4800) {
                // A pause, device restart, or timestamp jump. Start a new
                // segment at the source's real position.
                absStart = ptsAbs;
                [converter reset];
            } else {
                absStart = source.nextFrame;
            }
        }
        if (absStart < 0) {
            absStart = 0;
        }
        // A jump of more than 100 ms in the future is a discontinuity (pause or
        // recovery). Skip the silent gap rather than encoding minutes of it.
        if (absStart > _outFrame + 4800) {
            _outFrame = absStart;
        }
        [self trimMixLocked];

        if (frames > 0) {
            int64_t skip = 0;
            if (absStart < _mixStart) {
                skip = _mixStart - absStart;
            }
            if (skip < frames) {
                int64_t absEnd = absStart + frames;
                int64_t neededFrames = absEnd - _mixStart;
                int64_t haveFrames = (int64_t)(_mixBuffer.length / (2 * sizeof(float)));
                if (neededFrames > haveFrames) {
                    NSUInteger oldLength = _mixBuffer.length;
                    [_mixBuffer increaseLengthBy:(NSUInteger)(neededFrames - haveFrames) * 2 * sizeof(float)];
                    memset((uint8_t *)_mixBuffer.mutableBytes + oldLength, 0,
                           _mixBuffer.length - oldLength);
                }
                float *mix = (float *)_mixBuffer.mutableBytes;
                const float *left = converted.floatChannelData[0];
                const float *right = converted.floatChannelData[1];
                for (int64_t index = skip; index < frames; index++) {
                    int64_t frame = absStart + index - _mixStart;
                    if (frame < 0) {
                        continue;
                    }
                    mix[frame * 2] += left[index];
                    mix[frame * 2 + 1] += right[index];
                }
                if (absEnd > source.dataThrough) {
                    source.dataThrough = absEnd;
                }
            }
        }
        source.nextFrame = absStart + MAX(frames,
            (int64_t)llround((double)inputFrames * 48000.0 / asbd->mSampleRate));
        source.lastIngest = [NSProcessInfo processInfo].systemUptime;
        [self encodeReadyLocked];
    }
}

- (void)invalidate {
    @synchronized(self) {
        _sink = NULL;
        _sinkContext = NULL;
        _invalidating = YES;
        _encoder = nil;
        _mixBuffer = nil;
        self.systemSource = nil;
        self.micSource = nil;
    }
}

@end

API_AVAILABLE(macos(12.3))
@interface LegendRecorder : NSObject <SCStreamOutput, SCStreamDelegate, AVCaptureAudioDataOutputSampleBufferDelegate>
@property (nonatomic, assign) LRState state;
@property (nonatomic, strong) LegendStreamEncoder *streamEncoder;
@property (nonatomic, strong) LegendStreamAudio *streamAudio;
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
@property (nonatomic, assign) BOOL lowImpact;
/// Capture frame-rate cap set by Frame Guard at runtime. Zero means the
/// requested session FPS. Lowering it makes ScreenCaptureKit composite and
/// deliver fewer frames at the source and slows the pacing timer.
@property (nonatomic, assign) uint32_t captureFps;
/// The active stream configuration, kept so a runtime FPS cap can update
/// minimumFrameInterval through updateConfiguration:completionHandler:.
@property (nonatomic, strong) SCStreamConfiguration *streamConfiguration;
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
/// Seconds between recording keyframes (1-10) for the H.264/HEVC writer.
@property (nonatomic, assign) uint32_t keyframeIntervalSecs;
@property (nonatomic, assign) uint32_t bitrate;
@property (nonatomic, assign) uint32_t audioBitrate;
@property (nonatomic, assign) uint64_t framesAppended;
@property (nonatomic, assign) uint64_t framesDropped;
@property (nonatomic, assign) uint64_t framesSkipped;
@property (nonatomic, assign) uint64_t audioFrames;
@end

@implementation LegendRecorder

/// Capture callbacks run on these queues. Balanced recordings use
/// user-initiated scheduling so frames stay on time; low-impact recordings
/// use utility scheduling so other apps keep priority on busy Macs.
- (void)createQueuesForLowImpact:(BOOL)lowImpact {
    dispatch_qos_class_t qos = lowImpact ? QOS_CLASS_UTILITY : QOS_CLASS_USER_INITIATED;
    dispatch_queue_attr_t attr = dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL, qos, 0);
    self.videoQueue = dispatch_queue_create("so.legend.recorder.video", attr);
    self.audioQueue = dispatch_queue_create("so.legend.recorder.audio", attr);
    self.micQueue = dispatch_queue_create("so.legend.recorder.mic", attr);
}

- (instancetype)init {
    self = [super init];
    if (self) {
        _state = LRStateIdle;
        [self createQueuesForLowImpact:NO];
        _lastVideoPts = kCMTimeInvalid;
        _sessionStart = kCMTimeInvalid;
        _finishing = NO;
    }
    return self;
}

- (void)dealloc {
    legend_end_recording_activity();
    [_streamEncoder invalidate];
    [_streamAudio invalidate];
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
          audioBitrate:(uint32_t)audioBitrate
          includeCursor:(BOOL)includeCursor
       excludeOwnWindows:(BOOL)excludeOwnWindows
             lowImpact:(BOOL)lowImpact
   keyframeIntervalSecs:(uint32_t)keyframeIntervalSecs {
    if (codec.length == 0) {
        [self failWithMessage:@"Invalid recording parameters."];
        return -4;
    }
    if (path.length == 0) {
        // Stream-only: the session needs a configured live encoder because
        // there is no output file to write.
        BOOL hasStream = NO;
        @synchronized(self) {
            hasStream = (self.streamEncoder != nil);
        }
        if (!hasStream) {
            [self failWithMessage:@"No output file or live stream was configured for this session."];
            return -4;
        }
    }
    if (width < 16 || height < 16 || width > 8192 || height > 8192) {
        [self failWithMessage:@"Output size must be between 16×16 and 8192×8192."];
        return -4;
    }
    if (fps == 0 || fps > 240) {
        [self failWithMessage:@"Frame rate must be between 1 and 240 FPS."];
        return -4;
    }
    BOOL prores = LegendCodecIsProRes(codec);
    if (![codec isEqualToString:@"h264"] && ![codec isEqualToString:@"hevc"] && !prores) {
        [self failWithMessage:@"AV1 encoding is not available in this build. Choose H.264, HEVC, or ProRes."];
        return -5;
    }
    if (bitrate == 0 && !prores) {
        [self failWithMessage:@"Bitrate must be greater than zero."];
        return -4;
    }
    if (audioBitrate == 0) {
        audioBitrate = 128000;
    }

    [self stopFramePacer];
    @synchronized(self) {
        if (self.state == LRStatePreparing || self.state == LRStateRecording ||
            self.state == LRStatePaused || self.state == LRStateFinalizing) {
            return -2;
        }

        self.path = path ?: @"";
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
        self.keyframeIntervalSecs =
            (keyframeIntervalSecs >= 1 && keyframeIntervalSecs <= 10) ? keyframeIntervalSecs : 2;
        self.captureFps = 0;
        self.streamConfiguration = nil;
        self.codec = codec;
        self.hardwareMode = hardwareMode;
        self.captureSystemAudio = systemAudio;
        self.micUID = microphoneUID;
        self.captureMicrophone = microphoneUID.length > 0;
        self.bitrate = bitrate;
        self.audioBitrate = audioBitrate;
        self.includeCursor = includeCursor;
        self.excludeOwnWindows = excludeOwnWindows;
        self.lowImpact = lowImpact;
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
    [self createQueuesForLowImpact:lowImpact];

    if (self.captureMicrophone &&
        [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio] != AVAuthorizationStatusAuthorized) {
        [self failWithMessage:@"Microphone access is not granted. Allow Legend in System Settings → Privacy & Security → Microphone."];
        return -3;
    }

    // Tell macOS this is active recording work (balanced: user-initiated,
    // low impact: utility) and keep the Mac awake until the session ends.
    legend_begin_recording_activity(lowImpact ? 1 : 0);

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
        if (self.lowImpact) {
            // A short queue uses less memory and lets the capture finish drain
            // faster; changed frames still arrive at the requested rate.
            configuration.queueDepth = 3;
        } else {
            configuration.queueDepth = queuedFrameBytes > 64ull * 1024ull * 1024ull ? 3 : 6;
        }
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

        // An empty path is a stream-only session: no AVAssetWriter is created,
        // so no file is written. The live encoder still gets every frame.
        BOOL streamOnly = (self.path.length == 0);
        BOOL prores = LegendCodecIsProRes(self.codec);
        if (streamOnly) {
            self.writer = nil;
        } else {
            NSURL *url = [NSURL fileURLWithPath:self.path];
            // ProRes needs a QuickTime movie; MP4 is the container for H.264/HEVC.
            self.writer = [AVAssetWriter assetWriterWithURL:url
                                                   fileType:prores ? AVFileTypeQuickTimeMovie : AVFileTypeMPEG4
                                                      error:&error];
            if (!self.writer) {
                [self failWithMessage:error.localizedDescription ?: @"The output file could not be created."];
                return;
            }
        }

        BOOL hevc = [self.codec isEqualToString:@"hevc"];
        AVVideoCodecType codecType = AVVideoCodecTypeH264;
        CMVideoCodecType codecKind = kCMVideoCodecType_H264;
        NSString *codecLabel = @"H.264";
        if (hevc) {
            codecType = AVVideoCodecTypeHEVC;
            codecKind = kCMVideoCodecType_HEVC;
            codecLabel = @"HEVC";
        } else if ([self.codec isEqualToString:@"prores422lt"]) {
            codecType = AVVideoCodecTypeAppleProRes422LT;
            codecKind = kCMVideoCodecType_AppleProRes422LT;
            codecLabel = @"ProRes 422 LT";
        } else if ([self.codec isEqualToString:@"prores422"]) {
            codecType = AVVideoCodecTypeAppleProRes422;
            codecKind = kCMVideoCodecType_AppleProRes422;
            codecLabel = @"ProRes 422";
        } else if ([self.codec isEqualToString:@"prores422hq"]) {
            codecType = AVVideoCodecTypeAppleProRes422HQ;
            codecKind = kCMVideoCodecType_AppleProRes422HQ;
            codecLabel = @"ProRes 422 HQ";
        } else if ([self.codec isEqualToString:@"prores4444"]) {
            codecType = AVVideoCodecTypeAppleProRes4444;
            codecKind = kCMVideoCodecType_AppleProRes4444;
            codecLabel = @"ProRes 4444";
        }

        NSMutableDictionary *videoSettings = [@{
            AVVideoCodecKey: codecType,
            AVVideoWidthKey: @(self.outWidth),
            AVVideoHeightKey: @(self.outHeight),
        } mutableCopy];
        if (!prores) {
            NSMutableDictionary *compression = [@{
                AVVideoAverageBitRateKey: @(self.bitrate),
                AVVideoExpectedSourceFrameRateKey: @(self.fps),
                AVVideoMaxKeyFrameIntervalKey: @(MAX(self.fps, 1u) * self.keyframeIntervalSecs),
                AVVideoAllowFrameReorderingKey: @NO,
            } mutableCopy];
            if (!hevc) {
                compression[AVVideoProfileLevelKey] = AVVideoProfileLevelH264HighAutoLevel;
            }
            videoSettings[AVVideoCompressionPropertiesKey] = compression;

            NSDictionary *encoderSpecification = LegendEncoderSpecification(codecKind, self.hardwareMode);
            if (encoderSpecification) {
                videoSettings[AVVideoEncoderSpecificationKey] = encoderSpecification;
            }
        }

        self.videoInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
                                                           outputSettings:videoSettings];
        self.videoInput.expectsMediaDataInRealTime = YES;

        if (self.writer && ![self.writer canAddInput:self.videoInput]) {
            [self failWithMessage:@"The selected video encoder is not supported for this configuration."];
            return;
        }
        [self.writer addInput:self.videoInput];

        if (!streamOnly) {
            self.adaptor = [AVAssetWriterInputPixelBufferAdaptor
                assetWriterInputPixelBufferAdaptorWithAssetWriterInput:self.videoInput
                                           sourcePixelBufferAttributes:@{
                (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA),
            }];
        }

        NSDictionary *audioSettings = @{
            AVFormatIDKey: @(kAudioFormatMPEG4AAC),
            AVSampleRateKey: @48000,
            AVNumberOfChannelsKey: @2,
            AVEncoderBitRateKey: @(self.audioBitrate),
        };

        if (self.captureSystemAudio) {
            self.systemAudioInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                                      outputSettings:audioSettings];
            self.systemAudioInput.expectsMediaDataInRealTime = YES;
            if (self.writer && ![self.writer canAddInput:self.systemAudioInput]) {
                [self failWithMessage:@"System audio could not be added to this recording."];
                return;
            }
            [self.writer addInput:self.systemAudioInput];
        }

        if (self.captureMicrophone) {
            self.micInput = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio
                                                              outputSettings:audioSettings];
            self.micInput.expectsMediaDataInRealTime = YES;
            if (self.writer && ![self.writer canAddInput:self.micInput]) {
                [self failWithMessage:@"The microphone track could not be added to this recording."];
                return;
            }
            [self.writer addInput:self.micInput];
        }

        if (self.writer && ![self.writer startWriting]) {
            [self failWithMessage:self.writer.error.localizedDescription ?: @"The encoder could not start."];
            return;
        }

        if (streamOnly) {
            self.encoderLabel = @"Stream only";
        } else if (LegendCodecIsProRes(self.codec)) {
            self.encoderLabel = codecLabel;
        } else {
            NSString *hardwareLabel = self.hardwareMode == 3
                ? @"CPU software"
                : (self.hardwareMode == 2
                    ? @"GPU hardware required"
                    : (self.hardwareMode == 1 ? @"hardware preferred" : @"system-selected"));
            self.encoderLabel = [NSString stringWithFormat:@"%@, %@", codecLabel, hardwareLabel];
        }
        if (getenv("LEGEND_DEBUG")) {
            fprintf(stderr, "legend: recording encoder %s\n", self.encoderLabel.UTF8String);
        }

        if (self.captureMicrophone && ![self startMicrophone:&error]) {
            [self failWithMessage:error.localizedDescription ?: @"The microphone could not be started."];
            return;
        }

        self.streamConfiguration = configuration;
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
    if (self.writer) {
        if (self.writer.status != AVAssetWriterStatusWriting) {
            return NO;
        }
        [self.writer startSessionAtSourceTime:pts];
        if (self.writer.status == AVAssetWriterStatusFailed) {
            NSString *message = self.writer.error.localizedDescription ?: @"The recording session could not start.";
            [self failWithMessage:message];
            return NO;
        }
    }
    self.sessionStarted = YES;
    self.sessionStart = pts;
    self.startedUptime = [NSProcessInfo processInfo].systemUptime;
    return YES;
}

/// The capture rate in effect now: the requested FPS unless Frame Guard set a
/// lower cap. A cap above the requested rate is ignored.
- (uint32_t)effectiveCaptureFps {
    uint32_t cap = self.captureFps;
    if (cap == 0 || cap > self.fps) {
        return self.fps;
    }
    return cap;
}

/// ScreenCaptureKit only emits idle samples when it thinks the screen is
/// static, and the interval between them is not guaranteed to match the
/// requested frame rate. A lightweight timer fills those gaps from the last
/// complete image so the recording keeps a steady cadence instead of slowing
/// to whatever rate SCK happens to deliver.
- (void)startFramePacer {
    [self stopFramePacer];
    uint32_t fps = [self effectiveCaptureFps];
    if (fps == 0 || self.lowImpact) {
        // Low-impact mode appends only frames ScreenCaptureKit reports when
        // the screen changes. Static screens do no duplicate encoding work,
        // and the MP4 stays valid at a variable frame rate.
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
        if (self.writer && !self.videoInput.readyForMoreMediaData) {
            return;
        }

        uint32_t captureFps = [self effectiveCaptureFps];
        if (captureFps == 0) {
            return;
        }
        CMTime next = CMTimeAdd(self.lastVideoPts, CMTimeMake(1, (int32_t)captureFps));
        NSTimeInterval recorded = CMTimeGetSeconds(CMTimeSubtract(next, self.sessionStart));
        NSTimeInterval elapsed = [NSProcessInfo processInfo].systemUptime - self.startedUptime;
        elapsed -= self.totalPausedSeconds;
        if (recorded > elapsed + 0.001) {
            return;
        }

        if (!self.writer) {
            // Stream-only: count the frame and hand it to the live encoder.
            self.framesAppended += 1;
            self.lastVideoPts = next;
            [self.streamEncoder encodePixelBuffer:self.lastPixelBuffer atPTS:next];
        } else if ([self.adaptor appendPixelBuffer:self.lastPixelBuffer withPresentationTime:next]) {
            self.framesAppended += 1;
            self.lastVideoPts = next;
            [self.streamEncoder encodePixelBuffer:self.lastPixelBuffer atPTS:next];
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

        // Always keep the newest image so the frame pacer duplicates current
        // content even when this sample is not encoded.
        CVPixelBufferRetain(samplePixelBuffer);
        CVPixelBufferRelease(self.lastPixelBuffer);
        self.lastPixelBuffer = samplePixelBuffer;

        // Cap real content at the current capture rate. ScreenCaptureKit can
        // deliver at display refresh (for example 60 Hz) while recording at
        // 30 FPS, and Frame Guard can lower the cap to 75% steps while the Mac
        // is busy; dropping near-duplicates keeps the MP4 cadence correct and
        // avoids extra encoder work. The frame pacer fills idle gaps.
        uint32_t captureFps = [self effectiveCaptureFps];
        if (captureFps == 0) {
            captureFps = self.fps;
        }
        if (CMTIME_IS_VALID(self.lastVideoPts)) {
            CMTime interval = CMTimeMake(1, (int32_t)captureFps);
            CMTime minGap = CMTimeMultiplyByFloat64(interval, 0.72);
            CMTime earliest = CMTimeAdd(self.lastVideoPts, minGap);
            if (CMTimeCompare(adjusted, earliest) < 0) {
                return;
            }
        }

        if (!self.writer) {
            // Stream-only: no AVAssetWriter; count the frame and hand it to the
            // live encoder, which scales and rate-limits it.
            self.framesAppended += 1;
            self.lastVideoPts = adjusted;
            [self.streamEncoder encodePixelBuffer:samplePixelBuffer atPTS:adjusted];
            return;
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
            [self.streamEncoder encodePixelBuffer:samplePixelBuffer atPTS:adjusted];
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

        CMTime offset = CMTimeMakeWithSeconds(self.totalPausedSeconds, 1000000000);
        CMSampleBufferRef adjusted = LegendRetimedSampleBuffer(sampleBuffer, offset);
        if (!adjusted) {
            return;
        }
        // Feed the live mixer independently of the MP4 writer so slow disk
        // I/O never delays or silences the live audio track.
        LegendStreamAudio *streamAudio = self.streamAudio;
        if (streamAudio) {
            [streamAudio ingestSampleBuffer:adjusted sourceIndex:0];
        }
        if (!self.writer) {
            self.audioFrames += (uint64_t)CMSampleBufferGetNumSamples(sampleBuffer);
        } else if (self.systemAudioInput.readyForMoreMediaData) {
            BOOL appended = [self.systemAudioInput appendSampleBuffer:adjusted];
            if (appended) {
                self.audioFrames += (uint64_t)CMSampleBufferGetNumSamples(sampleBuffer);
            }
        }
        CFRelease(adjusted);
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

        CMTime offset = CMTimeMakeWithSeconds(self.totalPausedSeconds, 1000000000);
        CMSampleBufferRef adjusted = LegendRetimedSampleBuffer(sampleBuffer, offset);
        if (!adjusted) {
            return;
        }
        LegendStreamAudio *streamAudio = self.streamAudio;
        if (streamAudio) {
            [streamAudio ingestSampleBuffer:adjusted sourceIndex:1];
        }
        if (!self.writer) {
            self.audioFrames += (uint64_t)CMSampleBufferGetNumSamples(sampleBuffer);
        } else if (self.micInput.readyForMoreMediaData) {
            BOOL appended = [self.micInput appendSampleBuffer:adjusted];
            if (appended) {
                self.audioFrames += (uint64_t)CMSampleBufferGetNumSamples(sampleBuffer);
            }
        }
        CFRelease(adjusted);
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
    legend_end_recording_activity();
    [self.streamEncoder invalidate];
    [self.streamAudio invalidate];
    [self stopFramePacer];
    [self endWriterSessionIfNeeded];
    @synchronized(self) {
        if (self.state != LRStateFinalizing || self.finishing) {
            return;
        }
        self.finishing = YES;
        if (self.path.length == 0) {
            // Stream-only: nothing to finalize on disk. The live encoders were
            // invalidated above, so completion only depends on captured frames.
            if (self.framesAppended == 0) {
                self.state = LRStateError;
                if (!self.errorMessage) {
                    self.errorMessage = @"No frames were captured.";
                }
            } else {
                self.state = LRStateCompleted;
            }
            self.stream = nil;
            AVCaptureSession *micSession = self.micSession;
            self.micSession = nil;
            dispatch_async(dispatch_get_main_queue(), ^{
                [micSession stopRunning];
            });
            return;
        }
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
    legend_end_recording_activity();
    [self.streamEncoder invalidate];
    [self.streamAudio invalidate];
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
        snapshot[@"capture_fps"] = @([self effectiveCaptureFps]);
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

- (int)configureStreamWithWidth:(uint32_t)width
                         height:(uint32_t)height
                            fps:(uint32_t)fps
                        bitrate:(uint32_t)bitrate
                                   keyframeInterval:(uint32_t)keyframeIntervalSecs
                           hardware:(int)hardwareMode
                  audioBitrate:(uint32_t)audioBitrate
                        context:(void *)context
                           sink:(LegendStreamSink)sink {
    if (!sink || !context || width < 16 || height < 16 || width > 8192 || height > 8192 ||
        (width % 2) != 0 || (height % 2) != 0 || fps == 0 || fps > 240 || bitrate == 0 ||
        keyframeIntervalSecs < 1 || keyframeIntervalSecs > 10 ||
        (audioBitrate != 0 && (audioBitrate < 32000 || audioBitrate > 320000))) {
        return -4;
    }
    @synchronized(self) {
        if (self.state == LRStatePreparing || self.state == LRStateRecording ||
            self.state == LRStatePaused || self.state == LRStateFinalizing) {
            return -2;
        }
    }
    [self.streamEncoder invalidate];
    [self.streamAudio invalidate];
    self.streamEncoder = nil;
    self.streamAudio = nil;
    LegendStreamEncoder *encoder = [[LegendStreamEncoder alloc] initWithWidth:width
                                                                       height:height
                                                                          fps:fps
                                                                      bitrate:bitrate
                                                           keyframeInterval:keyframeIntervalSecs
                                                                     hardware:hardwareMode
                                                                      context:context
                                                                         sink:sink];
    if (!encoder) {
        return -6;
    }
    LegendStreamAudio *audio = nil;
    if (audioBitrate > 0) {
        audio = [[LegendStreamAudio alloc] initWithBitrate:audioBitrate context:context sink:sink];
        if (!audio) {
            [encoder invalidate];
            return -7;
        }
    }
    @synchronized(self) {
        self.streamEncoder = encoder;
        self.streamAudio = audio;
    }
    return 0;
}

- (void)requestStreamKeyframe {
    [self.streamEncoder requestKeyframe];
}

- (int)setStreamBitrate:(uint32_t)bitrateBps {
    if (bitrateBps < 200000 || bitrateBps > 200000000) {
        return -4;
    }
    LegendStreamEncoder *encoder = nil;
    @synchronized(self) {
        encoder = self.streamEncoder;
    }
    if (!encoder) {
        return -1;
    }
    return [encoder setAverageBitrate:bitrateBps] ? 0 : -1;
}

- (int)setStreamFps:(uint32_t)fps {
    if (fps < 5 || fps > 60) {
        return -4;
    }
    LegendStreamEncoder *encoder = nil;
    @synchronized(self) {
        encoder = self.streamEncoder;
    }
    if (!encoder) {
        return -1;
    }
    return [encoder setFpsCap:fps] ? 0 : -1;
}

- (int)clearStream {
    @synchronized(self) {
        if (self.state == LRStatePreparing || self.state == LRStateRecording ||
            self.state == LRStatePaused || self.state == LRStateFinalizing) {
            return -2;
        }
    }
    [self.streamEncoder invalidate];
    [self.streamAudio invalidate];
    @synchronized(self) {
        self.streamEncoder = nil;
        self.streamAudio = nil;
    }
    return 0;
}

/// Stop the live encoders while a recording keeps writing the local MP4.
/// Detach them under the recorder lock, then invalidate outside it so drain
/// callbacks can finish without a lock cycle.
- (int)suspendStream {
    LegendStreamEncoder *encoder = nil;
    LegendStreamAudio *audio = nil;
    @synchronized(self) {
        encoder = self.streamEncoder;
        audio = self.streamAudio;
        self.streamEncoder = nil;
        self.streamAudio = nil;
    }
    [encoder invalidate];
    [audio invalidate];
    return 0;
}

/// Change the capture frame-rate cap while recording (Frame Guard). Updating
/// ScreenCaptureKit's configuration lowers the source capture rate itself, so
/// less GPU compositing and CPU work happens while the Mac is busy. In
/// balanced mode the pacing timer switches to the new cadence so the MP4
/// timeline keeps real time. Returns 0 on success or -4 for a bad rate.
- (int)applyCaptureFps:(uint32_t)fps {
    if (fps < 1 || fps > 240) {
        return -4;
    }
    SCStreamConfiguration *configuration = nil;
    SCStream *stream = nil;
    BOOL restartPacer = NO;
    @synchronized(self) {
        if (self.captureFps == fps) {
            return 0;
        }
        self.captureFps = fps;
        configuration = self.streamConfiguration;
        stream = self.stream;
        if (configuration) {
            configuration.minimumFrameInterval = CMTimeMake(1, (int32_t)fps);
        }
        restartPacer = !self.lowImpact && self.state == LRStateRecording && self.paceTimer != nil;
    }
    if (stream && configuration) {
        [stream updateConfiguration:configuration completionHandler:^(NSError *error) {
            if (error && getenv("LEGEND_DEBUG")) {
                fprintf(stderr, "legend: capture fps update failed: %s\n",
                        (error.localizedDescription ?: @"unknown").UTF8String);
            }
        }];
    }
    if (restartPacer) {
        [self startFramePacer];
    }
    return 0;
}

- (void)prepareForFree {
    legend_end_recording_activity();
    BOOL active = NO;
    @synchronized(self) {
        active = (self.state == LRStatePreparing || self.state == LRStateRecording ||
                  self.state == LRStatePaused);
    }
    if (active) {
        [self stop];
    }
    [self.streamEncoder invalidate];
    [self.streamAudio invalidate];
    self.streamEncoder = nil;
    self.streamAudio = nil;
    self.streamConfiguration = nil;
    self.captureFps = 0;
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
                          uint32_t audio_bitrate_bps,
                          int include_cursor,
                          int exclude_legend_windows,
                          int low_impact,
                          uint32_t keyframe_interval_secs) {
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
                    audioBitrate:audio_bitrate_bps
                      includeCursor:include_cursor != 0
                   excludeOwnWindows:exclude_legend_windows != 0
                         lowImpact:low_impact != 0
             keyframeIntervalSecs:keyframe_interval_secs];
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

int legend_recorder_configure_stream(void *handle,
                                     uint32_t width,
                                     uint32_t height,
                                     uint32_t fps,
                                     uint32_t bitrate_bps,
                                     uint32_t keyframe_interval_secs,
                                     int hardware_mode,
                                     uint32_t audio_bitrate_bps,
                                     void *context,
                                     LegendStreamSink sink) {
    if (!handle) {
        return -1;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    return [recorder configureStreamWithWidth:width
                                      height:height
                                         fps:fps
                                     bitrate:bitrate_bps
                            keyframeInterval:keyframe_interval_secs
                                    hardware:hardware_mode
                               audioBitrate:audio_bitrate_bps
                                     context:context
                                        sink:sink];
}

void legend_recorder_request_keyframe(void *handle) {
    if (!handle) {
        return;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    [recorder requestStreamKeyframe];
}

int legend_recorder_set_stream_bitrate(void *handle, uint32_t bitrate_bps) {
    if (!handle) {
        return -1;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    return [recorder setStreamBitrate:bitrate_bps];
}

int legend_recorder_set_stream_fps(void *handle, uint32_t fps) {
    if (!handle) {
        return -1;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    return [recorder setStreamFps:fps];
}

int legend_recorder_clear_stream(void *handle) {
    if (!handle) {
        return -1;
    }
        LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    return [recorder clearStream];
}

int legend_recorder_suspend_stream(void *handle) {
    if (!handle) {
        return -1;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    return [recorder suspendStream];
}

int legend_recorder_set_capture_fps(void *handle, uint32_t fps) {
    if (!handle) {
        return -1;
    }
    LegendRecorder *recorder = (__bridge LegendRecorder *)handle;
    return [recorder applyCaptureFps:fps];
}

#pragma mark - Screenshot

int legend_take_screenshot(const char *pathC,
                           uint32_t displayID,
                           uint32_t sourceKind,
                           uint64_t windowID,
                           uint32_t regionX,
                           uint32_t regionY,
                           uint32_t regionWidth,
                           uint32_t regionHeight,
                           int includeCursor) {
    if (!pathC || pathC[0] == '\0' || sourceKind > 2) {
        return -1;
    }
    NSString *path = [NSString stringWithUTF8String:pathC];
    if (!path) {
        return -1;
    }
    NSMutableArray<NSString *> *arguments = [NSMutableArray arrayWithObjects:@"-x", @"-t", @"png", nil];
    if (includeCursor) {
        [arguments addObject:@"-C"];
    }
    if (sourceKind == 1) {
        if (windowID == 0) {
            return -1;
        }
        [arguments addObjectsFromArray:@[@"-o", @"-l", [NSString stringWithFormat:@"%llu", windowID]]];
    } else {
        // ScreenCaptureKit's SCScreenshotManager is not in the 13.3 SDK used
        // for builds, so stills go through the system screencapture tool. The
        // child process inherits Legend's Screen Recording permission.
        CGRect bounds = CGDisplayBounds((CGDirectDisplayID)displayID);
        if (CGRectIsNull(bounds) || CGRectIsEmpty(bounds)) {
            return -2;
        }
        if (sourceKind == 2) {
            if (regionWidth < 16 || regionHeight < 16) {
                return -1;
            }
            CGFloat scale = LegendScaleForDisplay((CGDirectDisplayID)displayID);
            if (scale <= 0.0) {
                scale = 1.0;
            }
            bounds = CGRectMake(bounds.origin.x + regionX / scale,
                                bounds.origin.y + regionY / scale,
                                regionWidth / scale,
                                regionHeight / scale);
        }
        [arguments addObjectsFromArray:@[
            @"-R",
            [NSString stringWithFormat:@"%.0f,%.0f,%.0f,%.0f",
                                       bounds.origin.x,
                                       bounds.origin.y,
                                       bounds.size.width,
                                       bounds.size.height]
        ]];
    }
    [arguments addObject:path];
    NSUInteger count = arguments.count;
    char **argv = calloc(count + 2, sizeof(char *));
    if (!argv) {
        return -3;
    }
    argv[0] = strdup("/usr/sbin/screencapture");
    for (NSUInteger index = 0; index < count; index++) {
        argv[index + 1] = strdup([arguments[index] UTF8String]);
    }
    argv[count + 1] = NULL;
    BOOL argvValid = YES;
    for (NSUInteger index = 0; index <= count; index++) {
        if (!argv[index]) {
            argvValid = NO;
            break;
        }
    }
    if (!argvValid) {
        for (NSUInteger index = 0; index <= count; index++) {
            free(argv[index]);
        }
        free(argv);
        return -3;
    }
    // Run the capture tool as a child and wait with waitpid(). NSTask's
    // waitUntilExit pumps the main run loop, which would let Slint's timer fire
    // while the caller still holds its controller borrow.
    int devnull = open("/dev/null", O_WRONLY);
    posix_spawn_file_actions_t actions;
    posix_spawn_file_actions_init(&actions);
    if (devnull >= 0) {
        posix_spawn_file_actions_adddup2(&actions, devnull, STDOUT_FILENO);
        posix_spawn_file_actions_adddup2(&actions, devnull, STDERR_FILENO);
    }
    pid_t pid = 0;
    int spawnResult = posix_spawn(&pid, "/usr/sbin/screencapture", &actions, NULL, argv, environ);
    posix_spawn_file_actions_destroy(&actions);
    if (devnull >= 0) {
        close(devnull);
    }
    for (NSUInteger index = 0; index <= count; index++) {
        free(argv[index]);
    }
    free(argv);
    if (spawnResult != 0) {
        return -3;
    }
    int status = 0;
    while (waitpid(pid, &status, 0) < 0) {
        if (errno != EINTR) {
            return -3;
        }
    }
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        return -3;
    }
    if (![[NSFileManager defaultManager] fileExistsAtPath:path]) {
        return -4;
    }
    return 0;
}

#pragma mark - Global hotkeys

static LegendHotkeyHandler LegendHotkeyCallback = NULL;
static EventHotKeyRef LegendHotkeyRecord = NULL;
static EventHotKeyRef LegendHotkeyPause = NULL;
static EventHandlerRef LegendHotkeyHandlerRef = NULL;

static OSStatus LegendHotkeyEvent(EventHandlerCallRef nextHandler, EventRef event, void *userData) {
    (void)nextHandler;
    (void)userData;
    EventHotKeyID hotkeyID;
    if (GetEventParameter(event,
                          kEventParamDirectObject,
                          typeEventHotKeyID,
                          NULL,
                          sizeof(hotkeyID),
                          NULL,
                          &hotkeyID) != noErr) {
        return noErr;
    }
    LegendHotkeyHandler handler = LegendHotkeyCallback;
    if (handler && (hotkeyID.id == 1 || hotkeyID.id == 2)) {
        handler(hotkeyID.id);
    }
    return noErr;
}

int legend_hotkeys_register(LegendHotkeyHandler handler) {
    if (!handler) {
        return -1;
    }
    if (LegendHotkeyHandlerRef) {
        LegendHotkeyCallback = handler;
        return 0;
    }
    EventTypeSpec eventType = {kEventClassKeyboard, kEventHotKeyPressed};
    OSStatus status = InstallApplicationEventHandler(&LegendHotkeyEvent,
                                                     1,
                                                     &eventType,
                                                     NULL,
                                                     &LegendHotkeyHandlerRef);
    if (status != noErr) {
        LegendHotkeyHandlerRef = NULL;
        return -1;
    }
    EventHotKeyID recordID = {'Lgnd', 1};
    EventHotKeyID pauseID = {'Lgnd', 2};
    // Option-Command-R toggles recording; Option-Command-P pauses or resumes.
    // Carbon hotkeys are system-wide and do not need Accessibility access.
    status = RegisterEventHotKey(kVK_ANSI_R,
                                 optionKey | cmdKey,
                                 recordID,
                                 GetApplicationEventTarget(),
                                 0,
                                 &LegendHotkeyRecord);
    if (status != noErr) {
        LegendHotkeyRecord = NULL;
        RemoveEventHandler(LegendHotkeyHandlerRef);
        LegendHotkeyHandlerRef = NULL;
        return -1;
    }
    status = RegisterEventHotKey(kVK_ANSI_P,
                                 optionKey | cmdKey,
                                 pauseID,
                                 GetApplicationEventTarget(),
                                 0,
                                 &LegendHotkeyPause);
    if (status != noErr) {
        LegendHotkeyPause = NULL;
        UnregisterEventHotKey(LegendHotkeyRecord);
        LegendHotkeyRecord = NULL;
        RemoveEventHandler(LegendHotkeyHandlerRef);
        LegendHotkeyHandlerRef = NULL;
        return -1;
    }
    LegendHotkeyCallback = handler;
    return 0;
}

void legend_hotkeys_unregister(void) {
    if (LegendHotkeyRecord) {
        UnregisterEventHotKey(LegendHotkeyRecord);
        LegendHotkeyRecord = NULL;
    }
    if (LegendHotkeyPause) {
        UnregisterEventHotKey(LegendHotkeyPause);
        LegendHotkeyPause = NULL;
    }
    if (LegendHotkeyHandlerRef) {
        RemoveEventHandler(LegendHotkeyHandlerRef);
        LegendHotkeyHandlerRef = NULL;
    }
    LegendHotkeyCallback = NULL;
}

#pragma mark - Sign-in web window

typedef void (*LegendWebLoginCallback)(void *context, const char *finalURL);

@interface LegendWebLoginController : NSObject <NSWindowDelegate, WKNavigationDelegate>
@property (nonatomic, strong) NSWindow *window;
@property (nonatomic, strong) WKWebView *webView;
@property (nonatomic, copy) NSString *redirectPrefix;
@property (nonatomic, assign) void *context;
@property (nonatomic, assign) LegendWebLoginCallback callback;
@property (nonatomic, assign) BOOL finished;
@end

static LegendWebLoginController *LegendActiveWebLogin = nil;

@implementation LegendWebLoginController

- (void)finishWithURL:(NSString *)url {
    if (self.finished) {
        return;
    }
    self.finished = YES;
    LegendWebLoginCallback callback = self.callback;
    void *context = self.context;
    self.callback = NULL;
    self.context = NULL;
    self.webView.navigationDelegate = nil;
    self.window.delegate = nil;
    [self.window orderOut:nil];
    if (LegendActiveWebLogin == self) {
        LegendActiveWebLogin = nil;
    }
    if (callback) {
        callback(context, url ? url.UTF8String : NULL);
    }
}

- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    [self finishWithURL:nil];
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
                    decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
    (void)webView;
    NSURL *url = navigationAction.request.URL;
    NSString *absolute = url.absoluteString ?: @"";
    if (self.redirectPrefix.length > 0 && [absolute hasPrefix:self.redirectPrefix]) {
        decisionHandler(WKNavigationActionPolicyCancel);
        [self finishWithURL:absolute];
        return;
    }
    decisionHandler(WKNavigationActionPolicyAllow);
}

- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
    (void)webView;
    (void)navigation;
    // A cancelled navigation is the intercepted redirect; keep the window
    // open on other errors so the user can retry or close it.
    if (error.code == NSURLErrorCancelled) {
        return;
    }
}

@end

static void LegendStartWebLogin(NSString *urlString,
                                NSString *redirectPrefix,
                                double timeoutSeconds,
                                void *context,
                                LegendWebLoginCallback callback) {
    if (LegendActiveWebLogin) {
        [LegendActiveWebLogin finishWithURL:nil];
    }
    NSURL *url = [NSURL URLWithString:urlString];
    if (!url) {
        callback(context, NULL);
        return;
    }
    LegendWebLoginController *controller = [[LegendWebLoginController alloc] init];
    controller.redirectPrefix = redirectPrefix;
    controller.context = context;
    controller.callback = callback;
    NSRect frame = NSMakeRect(0, 0, 560, 700);
    NSWindow *window = [[NSWindow alloc] initWithContentRect:frame
                                                   styleMask:(NSWindowStyleMaskTitled |
                                                              NSWindowStyleMaskClosable |
                                                              NSWindowStyleMaskResizable)
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    window.title = @"Sign in";
    window.releasedWhenClosed = NO;
    window.delegate = controller;
    WKWebViewConfiguration *configuration = [[WKWebViewConfiguration alloc] init];
    configuration.websiteDataStore = [WKWebsiteDataStore defaultDataStore];
    WKWebView *webView = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, frame.size.width, frame.size.height)
                                            configuration:configuration];
    webView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    webView.navigationDelegate = controller;
    [window.contentView addSubview:webView];
    controller.window = window;
    controller.webView = webView;
    LegendActiveWebLogin = controller;
    [window center];
    [window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [webView loadRequest:[NSURLRequest requestWithURL:url]];
    if (timeoutSeconds > 0.5) {
        __weak LegendWebLoginController *weakController = controller;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(timeoutSeconds * NSEC_PER_SEC)),
                       dispatch_get_main_queue(), ^{
            LegendWebLoginController *strong = weakController;
            if (strong && !strong.finished) {
                [strong finishWithURL:nil];
            }
        });
    }
}

void legend_oauth_web_login(const char *url,
                            const char *redirectPrefix,
                            double timeoutSeconds,
                            void *context,
                            LegendWebLoginCallback callback) {
    if (!url || !callback) {
        if (callback) {
            callback(context, NULL);
        }
        return;
    }
    NSString *urlString = [NSString stringWithUTF8String:url];
    NSString *prefix = redirectPrefix ? [NSString stringWithUTF8String:redirectPrefix] : @"";
    if (!urlString) {
        callback(context, NULL);
        return;
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        LegendStartWebLogin(urlString, prefix, timeoutSeconds, context, callback);
    });
}

void legend_oauth_web_cancel(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (LegendActiveWebLogin) {
            [LegendActiveWebLogin finishWithURL:nil];
        }
    });
}
