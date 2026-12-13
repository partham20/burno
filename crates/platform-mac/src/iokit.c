// BurnO macOS transport: MMC authoring devices through IOKit's SCSITaskDeviceInterface.
// C ABI used by src/lib.rs. All functions are synchronous; one handle is used by one thread.

#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOKitLib.h>
#include <IOKit/IOCFPlugIn.h>
#include <IOKit/scsi/SCSITaskLib.h>
#include <IOKit/storage/IOStorageDeviceCharacteristics.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// Errors returned besides IOReturn values.
#define BURNO_ERR_NOT_FOUND   (-1)
#define BURNO_ERR_PLUGIN      (-2)
#define BURNO_ERR_BUSY        (-3)
#define BURNO_ERR_TASK        (-4)

typedef struct burno_mac {
    io_service_t service;
    IOCFPlugInInterface **plugin;
    MMCDeviceInterface **mmc;
    SCSITaskDeviceInterface **dev;
    SCSITaskInterface **task;
} burno_mac;

static CFMutableDictionaryRef authoring_match(void) {
    CFMutableDictionaryRef sub = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFDictionarySetValue(sub, CFSTR(kIOPropertySCSITaskDeviceCategory), CFSTR(kIOPropertySCSITaskAuthoringDevice));
    CFMutableDictionaryRef m = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
    CFDictionarySetValue(m, CFSTR(kIOPropertyMatchKey), sub);
    CFRelease(sub);
    return m;  // consumed by IOServiceGetMatchingServices
}

// Registry entry IDs of all authoring devices; returns the count (at most `cap` written).
int burno_mac_list(uint64_t *ids, int cap) {
    io_iterator_t it = 0;
    if (IOServiceGetMatchingServices(kIOMainPortDefault, authoring_match(), &it) != kIOReturnSuccess) return 0;
    int n = 0;
    io_service_t s;
    while ((s = IOIteratorNext(it)) != 0) {
        uint64_t id = 0;
        if (IORegistryEntryGetRegistryEntryID(s, &id) == kIOReturnSuccess) {
            if (n < cap) ids[n] = id;
            n++;
        }
        IOObjectRelease(s);
    }
    IOObjectRelease(it);
    return n;
}

// BSD name (e.g. "disk4") of the medium under the device, if a disc is loaded.
static int bsd_name(io_service_t s, char *out, size_t cap) {
    CFTypeRef v = IORegistryEntrySearchCFProperty(s, kIOServicePlane, CFSTR("BSD Name"), NULL, kIORegistryIterateRecursively);
    if (!v) return 0;
    int ok = CFGetTypeID(v) == CFStringGetTypeID() && CFStringGetCString(v, out, (CFIndex)cap, kCFStringEncodingUTF8);
    CFRelease(v);
    return ok;
}

void burno_mac_close(burno_mac *h) {
    if (!h) return;
    if (h->task) (*h->task)->Release(h->task);
    if (h->dev) {
        (*h->dev)->ReleaseExclusiveAccess(h->dev);
        (*h->dev)->Release(h->dev);
    }
    if (h->mmc) (*h->mmc)->Release(h->mmc);
    if (h->plugin) IODestroyPlugInInterface(h->plugin);
    if (h->service) IOObjectRelease(h->service);
    free(h);
}

// Vendor and product from the device's characteristics (for names); empty if unknown.
void burno_mac_ident(uint64_t id, char *vendor, size_t vcap, char *product, size_t pcap) {
    vendor[0] = product[0] = 0;
    io_service_t s = IOServiceGetMatchingService(kIOMainPortDefault, IORegistryEntryIDMatching(id));
    if (!s) return;
    CFTypeRef d = IORegistryEntryCreateCFProperty(s, CFSTR(kIOPropertyDeviceCharacteristicsKey), NULL, 0);
    if (d && CFGetTypeID(d) == CFDictionaryGetTypeID()) {
        CFTypeRef v = CFDictionaryGetValue(d, CFSTR(kIOPropertyVendorNameKey));
        if (v && CFGetTypeID(v) == CFStringGetTypeID()) CFStringGetCString(v, vendor, (CFIndex)vcap, kCFStringEncodingUTF8);
        v = CFDictionaryGetValue(d, CFSTR(kIOPropertyProductNameKey));
        if (v && CFGetTypeID(v) == CFStringGetTypeID()) CFStringGetCString(v, product, (CFIndex)pcap, kCFStringEncodingUTF8);
    }
    if (d) CFRelease(d);
    IOObjectRelease(s);
}

// Open the device with registry entry `id` and take exclusive access. A mounted disc keeps the
// system's own access; then BURNO_ERR_BUSY is returned and `bsd` gets the disc's BSD name so the
// caller can say what to unmount. Nothing is unmounted here.
int burno_mac_open(uint64_t id, burno_mac **out, char *bsd, size_t bsd_cap) {
    *out = NULL;
    if (bsd_cap) bsd[0] = 0;
    burno_mac *h = calloc(1, sizeof *h);
    if (!h) return BURNO_ERR_PLUGIN;
    h->service = IOServiceGetMatchingService(kIOMainPortDefault, IORegistryEntryIDMatching(id));
    if (!h->service) { free(h); return BURNO_ERR_NOT_FOUND; }
    SInt32 score = 0;
    IOReturn r = IOCreatePlugInInterfaceForService(h->service, kIOMMCDeviceUserClientTypeID, kIOCFPlugInInterfaceID, &h->plugin, &score);
    if (r != kIOReturnSuccess || !h->plugin) { burno_mac_close(h); return r ? r : BURNO_ERR_PLUGIN; }
    HRESULT hr = (*h->plugin)->QueryInterface(h->plugin, CFUUIDGetUUIDBytes(kIOMMCDeviceInterfaceID), (LPVOID *)&h->mmc);
    if (hr != S_OK || !h->mmc) { burno_mac_close(h); return BURNO_ERR_PLUGIN; }
    h->dev = (*h->mmc)->GetSCSITaskDeviceInterface(h->mmc);
    if (!h->dev) { burno_mac_close(h); return BURNO_ERR_PLUGIN; }
    r = (*h->dev)->ObtainExclusiveAccess(h->dev);
    if (r != kIOReturnSuccess) {
        if (r == kIOReturnBusy) bsd_name(h->service, bsd, bsd_cap);
        (*h->dev)->Release(h->dev);
        h->dev = NULL;
        burno_mac_close(h);
        return r == kIOReturnBusy ? BURNO_ERR_BUSY : r;
    }
    h->task = (*h->dev)->CreateSCSITask(h->dev);
    if (!h->task) { burno_mac_close(h); return BURNO_ERR_TASK; }
    *out = h;
    return 0;
}

// dir: 0 none, 1 out (host -> drive), 2 in (drive -> host).
// Returns 0 when the task completed (check *status), else an IOReturn / BURNO_ERR value.
int burno_mac_exec(burno_mac *h, const uint8_t *cdb, uint8_t cdb_len, uint8_t *buf, uint64_t len, int dir,
                   uint32_t timeout_ms, uint8_t *sense, uint32_t sense_cap, uint8_t *status, uint64_t *done) {
    SCSITaskInterface **t = h->task;
    *status = 0;
    *done = 0;
    IOReturn r = (*t)->SetCommandDescriptorBlock(t, (UInt8 *)cdb, cdb_len);
    if (r != kIOReturnSuccess) return r;
    IOVirtualRange range = { (IOVirtualAddress)buf, (IOByteCount)len };
    UInt8 d = dir == 1 ? kSCSIDataTransfer_FromInitiatorToTarget
            : dir == 2 ? kSCSIDataTransfer_FromTargetToInitiator : kSCSIDataTransfer_NoDataTransfer;
    r = (*t)->SetScatterGatherEntries(t, len ? &range : NULL, len ? 1 : 0, len, d);
    if (r != kIOReturnSuccess) return r;
    r = (*t)->SetTimeoutDuration(t, timeout_ms);
    if (r != kIOReturnSuccess) return r;
    SCSI_Sense_Data sd;
    memset(&sd, 0, sizeof sd);
    SCSITaskStatus st = kSCSITaskStatus_No_Status;
    UInt64 count = 0;
    // A transport-level failure (service response not TASK COMPLETE) comes back as an IOReturn here.
    r = (*t)->ExecuteTaskSync(t, &sd, &st, &count);
    if (r != kIOReturnSuccess) return r;
    *status = (uint8_t)st;
    *done = count;
    uint32_t n = sizeof sd < sense_cap ? (uint32_t)sizeof sd : sense_cap;
    memcpy(sense, &sd, n);
    return 0;
}
