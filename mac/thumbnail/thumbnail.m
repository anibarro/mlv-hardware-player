// Thumbnails for Finder. macOS runs this as a program of its own.
#import <QuickLookThumbnailing/QuickLookThumbnailing.h>
#import "../mlv.h"

static void freePicture(void *info, const void *data, size_t size) {
	CGSize *s = info;
	mlv_free_picture((uint8_t *)data, s->width, s->height);
	free(s);
}

static CGImageRef createPicture(NSURL *url, CGFloat max) {
	uint32_t w, h;
	uint8_t *rgba = mlv_picture(url.fileSystemRepresentation, max, &w, &h);
	if (!rgba) return NULL;
	CGSize *size = malloc(sizeof *size);
	*size = CGSizeMake(w, h);
	CGDataProviderRef data = CGDataProviderCreateWithData(size, rgba, (size_t)w * h * 4, freePicture);
	CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
	CGImageRef image = CGImageCreate(w, h, 8, 32, (size_t)w * 4, space, (CGBitmapInfo)kCGImageAlphaNoneSkipLast, data,
		NULL, true, kCGRenderingIntentDefault);
	CGColorSpaceRelease(space);
	CGDataProviderRelease(data);
	return image;
}

@interface ThumbnailProvider : QLThumbnailProvider
@end

@implementation ThumbnailProvider
- (void)provideThumbnailForFileRequest:(QLFileThumbnailRequest *)request
	completionHandler:(void (^)(QLThumbnailReply *, NSError *))handler {
	CGSize room = request.maximumSize;
	CGImageRef made = createPicture(request.fileURL, floor(MIN(room.width, room.height) * request.scale));
	if (!made) {
		handler(nil, [NSError errorWithDomain:NSCocoaErrorDomain code:NSFileReadCorruptFileError userInfo:nil]);
		return;
	}
	id image = CFBridgingRelease(made);
	CGFloat w = CGImageGetWidth(made), h = CGImageGetHeight(made);
	CGFloat fit = MIN(room.width / w, room.height / h);
	CGSize size = CGSizeMake(w * fit, h * fit);
	handler([QLThumbnailReply replyWithContextSize:size drawingBlock:^BOOL(CGContextRef context) {
		// Not `size`: on Retina screens the context has pixels, not points.
		CGContextDrawImage(context, CGContextGetClipBoundingBox(context), (__bridge CGImageRef)image);
		return YES;
	}], nil);
}
@end
