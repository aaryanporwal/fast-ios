// Draws one-page PDFs as PNGs with a transparent background, at any scale.
// sips can turn a PDF into a PNG too, but only at 1 pixel per point, and it
// ignores the page's rotation.
//
// raster <pixels per point> <in.pdf> <out.png> [<in.pdf> <out.png>]...

#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>

static BOOL draw(NSString *from, NSString *to, double scale) {
    CGPDFDocumentRef pdf = CGPDFDocumentCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:from]);
    CGPDFPageRef page = pdf ? CGPDFDocumentGetPage(pdf, 1) : NULL;
    if (!page) return NO;
    CGRect box = CGPDFPageGetBoxRect(page, kCGPDFMediaBox);
    int turn = ((CGPDFPageGetRotationAngle(page) % 360) + 360) % 360;
    CGSize size = turn % 180 ? CGSizeMake(box.size.height, box.size.width) : box.size;
    size_t width = (size_t)ceil(size.width * scale), height = (size_t)ceil(size.height * scale);
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef context = CGBitmapContextCreate(NULL, width, height, 8, 0, space, kCGImageAlphaPremultipliedLast);
    if (!context) return NO;
    CGContextScaleCTM(context, scale, scale);
    // Applies the page's rotation. It never enlarges, so the scale is above.
    CGContextConcatCTM(context, CGPDFPageGetDrawingTransform(
        page, kCGPDFMediaBox, CGRectMake(0, 0, size.width, size.height), 0, true));
    CGContextDrawPDFPage(context, page);
    CGImageRef image = CGBitmapContextCreateImage(context);
    CGImageDestinationRef file = CGImageDestinationCreateWithURL(
        (__bridge CFURLRef)[NSURL fileURLWithPath:to], CFSTR("public.png"), 1, NULL);
    if (!image || !file) return NO;
    CGImageDestinationAddImage(file, image, NULL);
    return CGImageDestinationFinalize(file);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        double scale = argc > 1 ? atof(argv[1]) : 0;
        if (scale <= 0 || argc < 4 || argc % 2) {
            fprintf(stderr, "usage: raster <pixels per point> <in.pdf> <out.png>...\n");
            return 2;
        }
        for (int i = 2; i < argc; i += 2) {
            if (!draw(@(argv[i]), @(argv[i + 1]), scale)) {
                fprintf(stderr, "cannot draw %s\n", argv[i]);
                return 1;
            }
        }
    }
    return 0;
}
