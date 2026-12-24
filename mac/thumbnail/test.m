// Asks macOS for the thumbnail of a clip at Retina size. It must fill the picture.
#import <AppKit/AppKit.h>
#import <QuickLookThumbnailing/QuickLookThumbnailing.h>

int main(int argc, char **argv) {
	QLThumbnailGenerationRequest *request = [[QLThumbnailGenerationRequest alloc]
		initWithFileAtURL:[NSURL fileURLWithPath:@(argv[1])]
		size:CGSizeMake(256, 256)
		scale:2
		representationTypes:QLThumbnailGenerationRequestRepresentationTypeThumbnail];
	[QLThumbnailGenerator.sharedGenerator generateBestRepresentationForRequest:request
		completionHandler:^(QLThumbnailRepresentation *made, NSError *error) {
		if (!made) {
			printf("no thumbnail: %s\n", error.description.UTF8String);
			exit(1);
		}
		NSBitmapImageRep *picture = [[NSBitmapImageRep alloc] initWithCGImage:made.CGImage];
		NSInteger w = picture.pixelsWide, h = picture.pixelsHigh;
		CGFloat corner = [picture colorAtX:w * 7 / 8 y:h / 8].alphaComponent;
		printf("%ld x %ld, top right corner %.0f%% covered\n", (long)w, (long)h, corner * 100);
		exit(w == 512 && corner == 1 ? 0 : 1);
	}];
	dispatch_main();
}
