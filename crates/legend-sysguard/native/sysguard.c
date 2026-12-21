// Legend Guard: one small C probe for local CPU, GPU, and memory load.
//
// The probe only reads kernel counters and driver statistics that already
// exist on this Mac. It allocates nothing on the hot path (IOKit objects are
// released before returning) and never writes to disk nor to the network.
// Keeping it in C lets Rust call it once a second with a plain C ABI.

#include <stdint.h>
#include <string.h>
#include <stdlib.h>
#include <unistd.h>

#include <mach/mach.h>
#include <mach/mach_host.h>
#include <mach/vm_statistics.h>
#include <sys/sysctl.h>

#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOKitLib.h>

// Mach CPU tick counters: user, system, idle, nice.
int legend_sysguard_read_ticks(uint32_t out[4]) {
    if (!out) {
        return -1;
    }
    host_cpu_load_info_data_t info;
    mach_msg_type_number_t count = HOST_CPU_LOAD_INFO_COUNT;
    kern_return_t result = host_statistics(mach_host_self(),
                                           HOST_CPU_LOAD_INFO,
                                           (host_info_t)&info,
                                           &count);
    if (result != KERN_SUCCESS) {
        return -1;
    }
    out[0] = info.cpu_ticks[0];
    out[1] = info.cpu_ticks[1];
    out[2] = info.cpu_ticks[2];
    out[3] = info.cpu_ticks[3];
    return 0;
}

// Read one percentage from a GPU driver's PerformanceStatistics dictionary.
// Drivers name the key slightly differently; try the common names in order.
static int LegendGpuPercentFromDictionary(CFDictionaryRef statistics) {
    if (!statistics) {
        return -1;
    }
    static const CFStringRef keys[] = {
        CFSTR("Device Utilization %"),
        CFSTR("Device Utilization % at cur p-state"),
        CFSTR("Renderer Utilization %"),
    };
    for (size_t index = 0; index < sizeof(keys) / sizeof(keys[0]); index++) {
        CFTypeRef value = CFDictionaryGetValue(statistics, keys[index]);
        if (!value || CFGetTypeID(value) != CFNumberGetTypeID()) {
            continue;
        }
        int percent = 0;
        if (CFNumberGetValue((CFNumberRef)value, kCFNumberIntType, &percent)) {
            if (percent < 0) {
                percent = 0;
            }
            if (percent > 100) {
                percent = 100;
            }
            return percent;
        }
    }
    return -1;
}

// Read the newest GPU busy percentage for one IOKit service class. Returns
// -1 when no accelerator publishes utilization counters.
static int LegendGpuPercentForClass(const char *class_name) {
    CFMutableDictionaryRef matching = IOServiceMatching(class_name);
    if (!matching) {
        return -1;
    }
    io_iterator_t iterator = 0;
    if (IOServiceGetMatchingServices(kIOMainPortDefault, matching, &iterator) != KERN_SUCCESS ||
        !iterator) {
        return -1;
    }
    int best = -1;
    io_object_t service = 0;
    while ((service = IOIteratorNext(iterator))) {
        CFTypeRef statistics = IORegistryEntryCreateCFProperty(
            service, CFSTR("PerformanceStatistics"), kCFAllocatorDefault, 0);
        if (statistics) {
            if (CFGetTypeID(statistics) == CFDictionaryGetTypeID()) {
                int percent = LegendGpuPercentFromDictionary((CFDictionaryRef)statistics);
                if (percent > best) {
                    best = percent;
                }
            }
            CFRelease(statistics);
        }
        IOObjectRelease(service);
    }
    IOObjectRelease(iterator);
    return best;
}

// GPU busy percentage (0-100), or -1 when the driver does not expose it.
// Intel and AMD GPUs publish "Device Utilization %" under IOAccelerator;
// Apple Silicon publishes it under AGXAccelerator. Trying both keeps the
// probe working across every Mac that can run ScreenCaptureKit.
int legend_sysguard_gpu_utilization(void) {
    static const char *classes[] = {"IOAccelerator", "AGXAccelerator"};
    int best = -1;
    for (size_t index = 0; index < sizeof(classes) / sizeof(classes[0]); index++) {
        int percent = LegendGpuPercentForClass(classes[index]);
        if (percent > best) {
            best = percent;
        }
        if (best >= 100) {
            break;
        }
    }
    return best;
}

// Approximate memory in use (active + wired + compressed pages) and the total
// installed physical memory. Returns 0 on success.
int legend_sysguard_memory(uint64_t *used_bytes, uint64_t *total_bytes) {
    if (!used_bytes || !total_bytes) {
        return -1;
    }
    uint64_t total = 0;
    size_t total_size = sizeof(total);
    if (sysctlbyname("hw.memsize", &total, &total_size, NULL, 0) != 0 || total == 0) {
        return -1;
    }
    vm_statistics64_data_t vm;
    mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
    if (host_statistics64(mach_host_self(),
                          HOST_VM_INFO64,
                          (host_info64_t)&vm,
                          &count) != KERN_SUCCESS) {
        return -1;
    }
    vm_size_t page_size = 0;
    if (host_page_size(mach_host_self(), &page_size) != KERN_SUCCESS || page_size == 0) {
        return -1;
    }
    uint64_t used_pages = (uint64_t)vm.active_count +
                          (uint64_t)vm.wire_count +
                          (uint64_t)vm.compressor_page_count;
    uint64_t used = used_pages * (uint64_t)page_size;
    if (used > total) {
        used = total;
    }
    *used_bytes = used;
    *total_bytes = total;
    return 0;
}
