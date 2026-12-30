// Folds and turns an iPhone Duo simulator. Runs inside the simulator, started
// with `simctl spawn`, and sends the vendor-defined HID event that the hinge
// slider and the rotate buttons of Xcode's Device Hub send. The hinge angle is
// read back from CoreMotion, so a fold that did not happen is an error.
//
//   fold read                 prints the hinge angle in degrees
//   fold set <degrees>        0 is closed, 180 is open
//   fold orient <orientation> portrait, landscape-left, landscape-right, pud
//
// The event's format and the CoreMotion calls are from hinge by Artem
// Novichkov (MIT), https://github.com/artemnovichkov/hinge; see
// THIRD_PARTY_NOTICES.md. All of it is private API: a new Xcode may change it.

#import <Foundation/Foundation.h>
#include <mach/mach_time.h>
#include <math.h>
#include <unistd.h>

typedef struct __IOHIDEvent *IOHIDEventRef;
typedef struct __IOHIDEventSystemClient *IOHIDEventSystemClientRef;
extern IOHIDEventRef IOHIDEventCreateVendorDefinedEvent(CFAllocatorRef, uint64_t time, uint32_t page, uint32_t usage,
                                                        uint32_t version, const uint8_t *data, CFIndex length,
                                                        uint32_t options);
extern IOHIDEventSystemClientRef IOHIDEventSystemClientCreateWithType(CFAllocatorRef, int type, CFDictionaryRef);
extern void IOHIDEventSystemClientDispatchEvent(IOHIDEventSystemClientRef, IOHIDEventRef);
extern CFDataRef IOCFSerialize(CFTypeRef, CFOptionFlags);

@interface CMAngle : NSObject
- (float)angleDegrees;
- (float)mechanicalAngleDegrees;
@end

@interface CMAngleManager : NSObject
+ (BOOL)isAvailable;
- (void)startAngleUpdatesToQueue:(NSOperationQueue *)queue handler:(void (^)(CMAngle *))handler;
- (void)stopAngleUpdates;
@end

enum { kPage = 0xFF61, kUsage = 0x5B, kSimpleClient = 4, kBinary = 1, kNoHinge = 3 };
static const double kTolerance = 0.5;
static const double kTimeout = 5;

static BOOL sendEvent(NSString *source, NSString *type, id value) {
    IOHIDEventSystemClientRef client = IOHIDEventSystemClientCreateWithType(NULL, kSimpleClient, NULL);
    if (!client) return NO;
    NSDictionary *payload = @{
        @"provider" : @"com.apple.Virtualization.VirtualMachines",
        @"source" : source,
        @"type" : type,
        @"value" : value
    };
    CFDataRef data = IOCFSerialize((__bridge CFTypeRef)payload, kBinary);
    IOHIDEventRef event = data ? IOHIDEventCreateVendorDefinedEvent(NULL, mach_absolute_time(), kPage, kUsage, 0,
                                                                    CFDataGetBytePtr(data), CFDataGetLength(data), 0)
                               : NULL;
    if (event) IOHIDEventSystemClientDispatchEvent(client, event);
    // Let the event leave before the process ends.
    usleep(20000);
    return event != NULL;
}

// From iOS 27.3 angleDegrees settles a few degrees off what was set;
// mechanicalAngleDegrees is exact. Older runtimes do not have it.
static double degreesOf(CMAngle *angle) {
    return [angle respondsToSelector:@selector(mechanicalAngleDegrees)] ? angle.mechanicalAngleDegrees
                                                                        : angle.angleDegrees;
}

// Follows the hinge until it is at `target` (any angle when negative).
// CoreMotion reports the current angle at once. Returns NAN when time runs out.
static double waitForAngle(double target, void (^start)(void)) {
    CMAngleManager *manager = [[NSClassFromString(@"CMAngleManager") alloc] init];
    __block double seen = NAN;
    [manager startAngleUpdatesToQueue:NSOperationQueue.mainQueue
                              handler:^(CMAngle *angle) {
                                double now = degreesOf(angle);
                                if (target < 0 || fabs(now - target) <= kTolerance) seen = now;
                              }];
    if (start) start();
    CFAbsoluteTime deadline = CFAbsoluteTimeGetCurrent() + kTimeout;
    while (isnan(seen) && CFAbsoluteTimeGetCurrent() < deadline) CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, false);
    [manager stopAngleUpdates];
    return seen;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        NSString *verb = argc > 1 ? @(argv[1]) : @"";
        NSString *value = argc > 2 ? @(argv[2]) : nil;
        if ([verb isEqual:@"orient"] && value) {
            return sendEvent(@"orientation-picker-control", @"enum", value) ? 0 : 1;
        }
        Class manager = NSClassFromString(@"CMAngleManager");
        if (!manager || ![manager isAvailable]) {
            fprintf(stderr, "this simulator reports no hinge\n");
            return kNoHinge;
        }
        double angle = NAN;
        if ([verb isEqual:@"read"]) {
            angle = waitForAngle(-1, nil);
        } else if ([verb isEqual:@"set"] && value) {
            double target = fmin(fmax(value.doubleValue, 0), 180);
            angle = waitForAngle(target, ^{
              sendEvent(@"hinge-slider-control", @"range", @(target));
            });
        } else {
            fprintf(stderr, "usage: fold read | set <degrees> | orient <orientation>\n");
            return 64;
        }
        if (isnan(angle)) {
            fprintf(stderr, "the hinge did not answer within %.0f s\n", kTimeout);
            return 1;
        }
        printf("%.1f\n", angle);
        return 0;
    }
}
