// Legend Guard: one small C probe for local CPU, GPU, and memory load.
//
// The probe only reads kernel counters and driver statistics that already
// exist on this Mac. It allocates nothing on the hot path (IOKit objects are
// released before returning) and never writes to disk nor to the network.
// Keeping it in C lets Rust call it once a second with a plain C ABI.
//
// The first call does the expensive work once: it resolves the host port,
// reads the constant memory total and page size, and matches the GPU
// accelerator services. Later calls only read counters from those cached
// handles, so a sample does no service lookup and no sysctl call.

#include <stdint.h>
#include <string.h>
#include <stdlib.h>
#include <unistd.h>
#include <pthread.h>

#include <mach/mach.h>
#include <mach/mach_host.h>
#include <mach/vm_statistics.h>
#include <sys/sysctl.h>

#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOKitLib.h>

#define LEGEND_MAX_GPU_SERVICES 8

static pthread_once_t legend_init_once = PTHREAD_ONCE_INIT;
static mach_port_t legend_host_port = MACH_PORT_NULL;
static uint64_t legend_memory_total = 0;
static vm_size_t legend_page_size = 0;
static io_service_t legend_gpu_services[LEGEND_MAX_GPU_SERVICES];
static int legend_gpu_service_count = 0;

// Match every GPU accelerator once and keep the service handles open for the
// life of the process. Accelerators are published before apps can start, so a
// single scan covers the common case; an eGPU added after launch is picked up
// on the next app start.
static void LegendInitGpuServices(void) {
    static const char *classes[] = {"IOAccelerator", "AGXAccelerator"};
    for (size_t index = 0; index < sizeof(classes) / sizeof(classes[0]); index++) {
        CFMutableDictionaryRef matching = IOServiceMatching(classes[index]);
        if (!matching) {
            continue;
        }
        io_iterator_t iterator = 0;
        if (IOServiceGetMatchingServices(kIOMainPortDefault, matching, &iterator) !=
                KERN_SUCCESS ||
            !iterator) {
            continue;
        }
        io_object_t service = 0;
        while ((service = IOIteratorNext(iterator))) {
            // AGXAccelerator can also match IOAccelerator, so skip a service
            // that was already stored from the first class.
            uint64_t entry_id = 0;
            if (IORegistryEntryGetRegistryEntryID(service, &entry_id) != KERN_SUCCESS) {
                entry_id = 0;
            }
            int duplicate = 0;
            for (int known = 0; known < legend_gpu_service_count; known++) {
                uint64_t known_id = 0;
                if (entry_id != 0 &&
                    IORegistryEntryGetRegistryEntryID(legend_gpu_services[known], &known_id) ==
                        KERN_SUCCESS &&
                    known_id == entry_id) {
                    duplicate = 1;
                    break;
                }
            }
            if (!duplicate && legend_gpu_service_count < LEGEND_MAX_GPU_SERVICES) {
                legend_gpu_services[legend_gpu_service_count++] = service;
                // Keep the reference returned by IOIteratorNext.
            } else {
                IOObjectRelease(service);
            }
        }
        IOObjectRelease(iterator);
    }
}

static void LegendInitOnce(void) {
    legend_host_port = mach_host_self();

    uint64_t total = 0;
    size_t total_size = sizeof(total);
    if (sysctlbyname("hw.memsize", &total, &total_size, NULL, 0) == 0) {
        legend_memory_total = total;
    }

    vm_size_t page_size = 0;
    if (host_page_size(legend_host_port, &page_size) != KERN_SUCCESS) {
        page_size = 0;
    }
    legend_page_size = page_size;

    LegendInitGpuServices();
}

static void LegendEnsureInit(void) {
    pthread_once(&legend_init_once, LegendInitOnce);
}

// Mach CPU tick counters: user, system, idle, nice.
int legend_sysguard_read_ticks(uint32_t out[4]) {
    if (!out) {
        return -1;
    }
    LegendEnsureInit();
    if (legend_host_port == MACH_PORT_NULL) {
        return -1;
    }
    host_cpu_load_info_data_t info;
    mach_msg_type_number_t count = HOST_CPU_LOAD_INFO_COUNT;
    kern_return_t result = host_statistics(legend_host_port,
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

// GPU busy percentage (0-100), or -1 when the driver does not expose it.
// Intel and AMD GPUs publish "Device Utilization %" under IOAccelerator;
// Apple Silicon publishes it under AGXAccelerator. The cached handles cover
// both, so one property read per accelerator is all a sample needs.
int legend_sysguard_gpu_utilization(void) {
    LegendEnsureInit();
    int best = -1;
    for (int index = 0; index < legend_gpu_service_count; index++) {
        CFTypeRef statistics = IORegistryEntryCreateCFProperty(legend_gpu_services[index],
                                                               CFSTR("PerformanceStatistics"),
                                                               kCFAllocatorDefault, 0);
        if (!statistics) {
            continue;
        }
        if (CFGetTypeID(statistics) == CFDictionaryGetTypeID()) {
            int percent = LegendGpuPercentFromDictionary((CFDictionaryRef)statistics);
            if (percent > best) {
                best = percent;
            }
        }
        CFRelease(statistics);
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
    LegendEnsureInit();
    if (legend_host_port == MACH_PORT_NULL || legend_memory_total == 0 ||
        legend_page_size == 0) {
        return -1;
    }
    vm_statistics64_data_t vm;
    mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
    if (host_statistics64(legend_host_port,
                          HOST_VM_INFO64,
                          (host_info64_t)&vm,
                          &count) != KERN_SUCCESS) {
        return -1;
    }
    uint64_t used_pages = (uint64_t)vm.active_count +
                          (uint64_t)vm.wire_count +
                          (uint64_t)vm.compressor_page_count;
    uint64_t used = used_pages * (uint64_t)legend_page_size;
    if (used > legend_memory_total) {
        used = legend_memory_total;
    }
    *used_bytes = used;
    *total_bytes = legend_memory_total;
    return 0;
}
