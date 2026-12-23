// Clip details for Finder and Spotlight. macOS loads this into its indexer.
// First, or the importer types are left out.
#import <CoreFoundation/CFPlugInCOM.h>
#import <CoreServices/CoreServices.h>
#import <Foundation/Foundation.h>
#include <stdatomic.h>
#import "../mlv.h"

#define FACTORY CFUUIDGetConstantUUIDWithBytes(NULL, \
	0x5E, 0x0C, 0x6B, 0x52, 0x7A, 0x0B, 0x4C, 0x1B, 0x9B, 0x0E, 0x3C, 0x7D, 0x51, 0xF2, 0xA6, 0xE4)

static Boolean import(void *this, CFMutableDictionaryRef attributes, CFStringRef type, CFStringRef path) {
	@autoreleasepool {
		MlvDetails d;
		if (!mlv_details([(__bridge NSString *)path fileSystemRepresentation], &d)) return false;
		NSMutableDictionary *out = (__bridge NSMutableDictionary *)attributes;
		void (^number)(CFStringRef, double) = ^(CFStringRef key, double value) {
			if (value > 0) out[(__bridge NSString *)key] = @(value);
		};
		number(kMDItemPixelWidth, d.width);
		number(kMDItemPixelHeight, d.height);
		number(kMDItemDurationSeconds, d.seconds);
		number(CFSTR("io_github_anibarro_mlv_frame_rate"), round(d.fps * 1000) / 1000);
		number(kMDItemFocalLength, d.focal_length);
		number(kMDItemFNumber, d.f_number);
		number(kMDItemExposureTimeSeconds, d.exposure);
		number(kMDItemISOSpeed, d.iso);
		number(kMDItemAudioChannelCount, d.channels);
		number(kMDItemAudioSampleRate, d.sample_rate);
		if (d.camera[0]) out[(__bridge NSString *)kMDItemAcquisitionModel] = @(d.camera);
		if (d.lens[0]) out[@"kMDItemLensModel"] = @(d.lens);
		NSDateFormatter *format = [NSDateFormatter new];
		format.locale = [NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
		format.dateFormat = @"yyyy-MM-dd HH:mm:ss";
		NSDate *date = [format dateFromString:@(d.date)];
		if (date) out[(__bridge NSString *)kMDItemContentCreationDate] = date;
		return true;
	}
}

// The rest is what every plug-in of this kind needs.
typedef struct {
	MDImporterInterfaceStruct *interface;
	atomic_uint references;
} Importer;

static ULONG retain(void *this) {
	return atomic_fetch_add(&((Importer *)this)->references, 1) + 1;
}

static ULONG release(void *this) {
	ULONG left = atomic_fetch_sub(&((Importer *)this)->references, 1) - 1;
	if (left == 0) {
		free(this);
		CFPlugInRemoveInstanceForFactory(FACTORY);
	}
	return left;
}

static HRESULT query(void *this, REFIID iid, LPVOID *out) {
	CFUUIDRef wanted = CFUUIDCreateFromUUIDBytes(NULL, iid);
	bool known = CFEqual(wanted, kMDImporterInterfaceID) || CFEqual(wanted, IUnknownUUID);
	CFRelease(wanted);
	*out = known ? this : NULL;
	if (known) retain(this);
	return known ? S_OK : E_NOINTERFACE;
}

static MDImporterInterfaceStruct interface = { NULL, query, retain, release, import };

__attribute__((visibility("default"))) void *MlvImporterFactory(CFAllocatorRef allocator, CFUUIDRef type) {
	if (!CFEqual(type, kMDImporterTypeID)) return NULL;
	Importer *importer = malloc(sizeof *importer);
	importer->interface = &interface;
	atomic_init(&importer->references, 1);
	CFPlugInAddInstanceForFactory(FACTORY);
	return importer;
}
