//! The session's pixels as the image a layer shows.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_core_foundation::{
    CFDictionary, CFNumber, CFRetained, CFString, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow,
    kIOSurfaceColorSpace, kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};

/// An image of `pixels`, rows `width` pixels wide as [`nsxiv_ng_render::Canvas`] holds them,
/// tagged sRGB, which owns the pixels from now on: a layer may read its image again at any
/// time, so the pixels must stay as they are while it lives, and go with it.
pub(crate) fn image(pixels: Vec<u32>, width: usize) -> Option<CFRetained<CGImage>> {
    let height = pixels.len().checked_div(width)?;
    // premultiplied 0xAARRGGBB in the machine's byte order, which is little endian
    let order = CGImageByteOrderInfo::Order32Little.0;
    let format = CGBitmapInfo(CGImageAlphaInfo::PremultipliedFirst.0 | order);
    owning(pixels, (width, height), format)
}

/// An image of `pixels`, four bytes each in `format`, rows without padding, tagged sRGB, which
/// owns them; None where they are not `width` x `height`, or none at all.
pub(crate) fn owning<T: Copy + Send>(
    pixels: Vec<T>,
    (width, height): (usize, usize),
    format: CGBitmapInfo,
) -> Option<CFRetained<CGImage>> {
    let bytes = size_of_val(pixels.as_slice());
    // a size whose bytes overflow is no image's
    if width.checked_mul(height)?.checked_mul(4)? != bytes || bytes == 0 {
        return None;
    }
    let pixels = Box::new(pixels);
    let data = pixels.as_ptr().cast::<c_void>();
    let info = Box::into_raw(pixels).cast::<c_void>();
    // SAFETY: `data` is `bytes` long and lives in the box behind `info` until `release`
    // frees it, which the provider calls once when it goes
    let provider = unsafe { CGDataProvider::with_data(info, data, bytes, Some(release::<T>)) };
    let Some(provider) = provider else {
        // SAFETY: no provider took the box, so it is still this function's to free
        unsafe { drop(Box::from_raw(info.cast::<Vec<T>>())) };
        return None;
    };
    let space = srgb()?;
    // SAFETY: the provider holds width x height pixels of 32 bits, rows without padding, and
    // the decode array may be null
    unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            width * 4,
            Some(&space),
            format,
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

fn srgb() -> Option<CFRetained<CGColorSpace>> {
    // SAFETY: a constant string Core Graphics defines
    CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
}

// Frees the pixels an image owned, once its provider goes.
unsafe extern "C-unwind" fn release<T>(info: *mut c_void, _: NonNull<c_void>, _: usize) {
    // SAFETY: `info` is the box `owning` gave the provider, which calls this once
    unsafe { drop(Box::from_raw(info.cast::<Vec<T>>())) };
}

/// How many surfaces frames take turns in at most: a stream of frames at 3024 × 1964 pixels
/// kept three in the window server's use at once, at 5120 × 2880 four.
pub(crate) const SURFACES: usize = 4;

/// The surfaces the window's frames are drawn into, in the window's size in pixels, and the
/// one a layer shows, which holds the last frame drawn.
pub(crate) struct Surfaces {
    list: Vec<CFRetained<IOSurfaceRef>>,
    size: (u32, u32),
    shown: Option<usize>,
}

impl Surfaces {
    pub(crate) fn new() -> Surfaces {
        Surfaces {
            list: Vec::new(),
            size: (0, 0),
            shown: None,
        }
    }

    /// A surface of `size` pixels to draw a frame into: the first the window server no
    /// longer uses, other than the one shown, or a new one where none is free and fewer than
    /// [`SURFACES`] are kept; none past that. A new size lets every surface go first.
    pub(crate) fn free(&mut self, size: (u32, u32)) -> Option<usize> {
        if size != self.size {
            self.clear();
            self.size = size;
        }
        let free =
            (0..self.list.len()).find(|&i| Some(i) != self.shown && !self.list[i].is_in_use());
        if free.is_some() || self.list.len() >= SURFACES {
            return free;
        }
        self.list.push(surface(size.0, size.1)?);
        Some(self.list.len() - 1)
    }

    pub(crate) fn get(&self, i: usize) -> &IOSurfaceRef {
        &self.list[i]
    }

    /// The surface shown, which holds the last frame drawn, if any does.
    pub(crate) fn shown(&self) -> Option<usize> {
        self.shown
    }

    /// The surface `i` is shown from now on, or, with none, no surface holds the last frame.
    pub(crate) fn show(&mut self, i: Option<usize>) {
        self.shown = i;
    }

    /// Lets every surface go.
    pub(crate) fn clear(&mut self) {
        self.list.clear();
        self.shown = None;
    }
}

// A surface of `width` × `height` premultiplied BGRA pixels, tagged sRGB as the frame's image
// was. Its rows start where IOSurface aligns them, which pads them where `width` × 4 bytes is
// not a multiple of that alignment: one asked for with unaligned rows shows wrong.
fn surface(width: u32, height: u32) -> Option<CFRetained<IOSurfaceRef>> {
    // SAFETY: a constant string IOSurface defines
    let key = unsafe { kIOSurfaceBytesPerRow };
    let row = IOSurfaceRef::align_property(key, usize::try_from(width.checked_mul(4)?).ok()?);
    let surface = bgra(width, height, u32::try_from(row).ok()?)?;
    stride(&surface)?;
    let space = srgb()?.property_list()?;
    // SAFETY: the color space key with a color space's property list, as IOSurface takes it
    unsafe { surface.set_value(kIOSurfaceColorSpace, &space) };
    Some(surface)
}

// A surface of `width` × `height` BGRA pixels, asked for with rows `row` bytes apart.
fn bgra(width: u32, height: u32, row: u32) -> Option<CFRetained<IOSurfaceRef>> {
    let number = |n: u32| CFNumber::new_i32(i32::try_from(n).ok()?).into();
    let (Some(w), Some(h), Some(row)) = (number(width), number(height), number(row)) else {
        return None;
    };
    let bytes = CFNumber::new_i32(4);
    // 'BGRA', the pixel format of the canvas's words in memory
    let format = CFNumber::new_i32(0x4247_5241);
    // SAFETY: constant strings IOSurface defines
    let keys: [&CFString; 5] = unsafe {
        [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfaceBytesPerRow,
            kIOSurfacePixelFormat,
        ]
    };
    let values: [&CFNumber; 5] = [&w, &h, &bytes, &row, &format];
    let properties = CFDictionary::from_slices(&keys, &values);
    // SAFETY: a dictionary of IOSurface's keys with numbers
    unsafe { IOSurfaceRef::new(properties.as_opaque()) }
}

// The words from the start of one of `surface`'s rows to the next, where it holds 4-byte
// pixels in rows at least its width long, all within its memory and a slice's bounds.
fn stride(surface: &IOSurfaceRef) -> Option<usize> {
    let (width, height, row) = (surface.width(), surface.height(), surface.bytes_per_row());
    let bytes = row
        .checked_mul(height)
        .filter(|&b| isize::try_from(b).is_ok())?;
    let fits = surface.bytes_per_element() == 4
        && width > 0
        && height > 0
        && row.is_multiple_of(4)
        && row / 4 >= width
        && surface.alloc_size() >= bytes;
    fits.then_some(row / 4)
}

// The start of `surface`'s memory as words, where it is aligned for them.
fn base(surface: &IOSurfaceRef) -> Option<*mut u32> {
    let base = surface.base_address().as_ptr().cast::<u32>();
    base.is_aligned().then_some(base)
}

// A surface locked for the CPU, unlocked when this goes, by a panic too.
struct Locked<'a> {
    surface: &'a IOSurfaceRef,
    options: IOSurfaceLockOptions,
}

impl<'a> Locked<'a> {
    fn new(surface: &'a IOSurfaceRef, options: IOSurfaceLockOptions) -> Option<Self> {
        // SAFETY: no seed asked for
        let locked = unsafe { surface.lock(options, std::ptr::null_mut()) } == 0;
        // a guard made eagerly would unlock, on its drop, a lock that failed
        if locked {
            Some(Locked { surface, options })
        } else {
            None
        }
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: locked in `new` with these options, no seed asked for
        unsafe { self.surface.unlock(self.options, std::ptr::null_mut()) };
    }
}

thread_local! {
    // The buffer a padded surface's pixels are packed in while drawn, kept so the next frame
    // does not allocate it again. It is out while this thread holds a surface's pixels as a
    // slice, so a callback that reaches for a surface's pixels then gets none rather than a
    // second slice over the same memory; a draw that panics leaves it out for good.
    static PACKED: Cell<Option<Vec<u32>>> = const { Cell::new(Some(Vec::new())) };
}

/// Draws into `surface`'s pixels through `draw`, as a canvas holds them, locked for it, and
/// says whether it did: not where it holds no canvas's pixels or cannot be locked, or while
/// this thread draws or copies a surface's pixels already, which leaves it as it was. Where
/// its rows are padded, `draw` gets them packed, written back after. Without `kept`, `draw`
/// must write every pixel, as those it gets may be any frame's.
pub(crate) fn draw_into(surface: &IOSurfaceRef, kept: bool, draw: impl FnOnce(&mut [u32])) -> bool {
    let Some(stride) = stride(surface) else {
        return false;
    };
    let Some(mut packed) = PACKED.take() else {
        return false;
    };
    let (width, height) = (surface.width(), surface.height());
    let locked = Locked::new(surface, IOSurfaceLockOptions(0));
    let start = locked.as_ref().and_then(|_| base(surface));
    if let Some(start) = start {
        // SAFETY: `start` is aligned for words, and the surface's memory, which the system
        // mapped, holds `height` rows `stride` words apart within a slice's bounds, as
        // `stride` checked; locked for writing while `locked` lives, past this slice. No other
        // slice of it lives meanwhile: this thread makes none while `PACKED` is out, and no
        // other thread holds the surface, which is neither Send nor Sync. The window server no
        // longer uses the surface `Surfaces::free` gave, which is not the one shown
        let memory = unsafe { std::slice::from_raw_parts_mut(start, stride * height) };
        if stride == width {
            draw(memory);
        } else {
            packed.resize(width * height, 0);
            if kept {
                let rows = packed.chunks_exact_mut(width);
                for (row, line) in rows.zip(memory.chunks_exact(stride)) {
                    row.copy_from_slice(&line[..width]);
                }
            }
            draw(packed.as_mut_slice());
            for (row, drawn) in memory
                .chunks_exact_mut(stride)
                .zip(packed.chunks_exact(width))
            {
                row[..width].copy_from_slice(drawn);
            }
        }
    }
    PACKED.set(Some(packed));
    start.is_some()
}

/// Copies the pixels of `from` into `to`, another surface of the same size, row by row
/// whatever their padding, and says whether it did: not where either holds no canvas's
/// pixels or cannot be locked, their sizes differ, or while this thread draws a surface's
/// pixels, which leaves `to` as it was.
pub(crate) fn copy(from: &IOSurfaceRef, to: &IOSurfaceRef) -> bool {
    // two references may name one surface, which its ID tells
    if from.id() == to.id() || (from.width(), from.height()) != (to.width(), to.height()) {
        return false;
    }
    let (Some(source_stride), Some(target_stride)) = (stride(from), stride(to)) else {
        return false;
    };
    // out while the slices below live, as `PACKED` says
    let Some(packed) = PACKED.take() else {
        return false;
    };
    let (width, height) = (from.width(), from.height());
    let read = Locked::new(from, IOSurfaceLockOptions::ReadOnly);
    let write = read
        .as_ref()
        .and_then(|_| Locked::new(to, IOSurfaceLockOptions(0)));
    let bases = write.as_ref().and_then(|_| Some((base(from)?, base(to)?)));
    if let Some((source, target)) = bases {
        // SAFETY: both bases are aligned for words, and each surface's memory holds `height`
        // rows its stride apart within a slice's bounds, as `stride` checked; locked while
        // `read` and `write` live, past these slices. They do not overlap, as `from` and `to`
        // are different surfaces by their IDs, and no other slice of either lives meanwhile,
        // as `draw_into` says
        let (source, target) = unsafe {
            (
                std::slice::from_raw_parts(source.cast_const(), source_stride * height),
                std::slice::from_raw_parts_mut(target, target_stride * height),
            )
        };
        let rows = target
            .chunks_exact_mut(target_stride)
            .zip(source.chunks_exact(source_stride));
        for (row, line) in rows {
            row[..width].copy_from_slice(&line[..width]);
        }
    }
    PACKED.set(Some(packed));
    bases.is_some()
}

/// Rows `top..top + rows` of `image`, which share its pixels.
pub(crate) fn rows(image: &CGImage, top: usize, rows: usize) -> Option<CFRetained<CGImage>> {
    let width = CGImage::width(Some(image));
    let rect = CGRect::new(
        CGPoint::new(0.0, top as f64),
        CGSize::new(width as f64, rows as f64),
    );
    CGImage::with_image_in_rect(Some(image), rect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::{CGBitmapContextCreate, CGContext};

    // The image's pixels as RGBA bytes in sRGB, as a bitmap context draws them.
    fn rgba(image: &CGImage) -> Vec<u8> {
        let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
        let mut bytes = vec![0u8; width * height * 4];
        let space = srgb().unwrap();
        // SAFETY: `bytes` holds width x height pixels of four bytes and outlives the context
        let context = unsafe {
            CGBitmapContextCreate(
                bytes.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }
        .unwrap();
        let all = CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64));
        CGContext::draw_image(Some(&context), all, Some(image));
        drop(context);
        bytes
    }

    #[test]
    fn a_frame_is_drawn_into_a_surface_the_window_server_no_longer_uses() {
        let mut surfaces = Surfaces::new();
        let size = (64, 48);
        let first = surfaces.free(size).unwrap();
        surfaces.show(Some(first));
        // the one shown is not drawn into, whether in use or not
        let second = surfaces.free(size).unwrap();
        assert_ne!(second, first);
        // one in use is not drawn into: a new one comes, up to the bound
        surfaces.get(second).increment_use_count();
        let third = surfaces.free(size).unwrap();
        assert!(third != first && third != second);
        surfaces.get(third).increment_use_count();
        let fourth = surfaces.free(size).unwrap();
        surfaces.get(fourth).increment_use_count();
        assert_eq!(surfaces.list.len(), SURFACES);
        assert_eq!(surfaces.free(size), None, "past the bound, none");
        assert_eq!(surfaces.list.len(), SURFACES, "and none made");
        // one the window server gave back is drawn into again
        surfaces.get(third).decrement_use_count();
        assert_eq!(surfaces.free(size), Some(third));
        // a surface holds the canvas's words as drawn, and a copy carries them over
        let words: Vec<u32> = (0..64 * 48).collect();
        assert!(draw_into(surfaces.get(third), true, |pixels| pixels
            .copy_from_slice(&words)));
        assert!(copy(surfaces.get(third), surfaces.get(first)));
        let mut read = Vec::new();
        assert!(draw_into(surfaces.get(first), true, |pixels| read
            .extend_from_slice(pixels)));
        assert_eq!(read, words);
        // a new size lets them all go
        assert_eq!(surfaces.free((32, 32)), Some(0));
        assert_eq!((surfaces.list.len(), surfaces.shown()), (1, None));
    }

    // The pixels of `surface` as a canvas holds them.
    fn contents(surface: &IOSurfaceRef) -> Vec<u32> {
        let mut read = Vec::new();
        assert!(draw_into(surface, true, |pixels| read.extend_from_slice(pixels)));
        read
    }

    #[test]
    fn padded_rows_are_drawn_and_copied_as_a_canvas_holds_them() {
        // rows 64 bytes past 16 pixels, as IOSurface keeps them when asked
        let (padded, tight) = (bgra(16, 8, 16 * 4 + 64).unwrap(), bgra(16, 8, 64).unwrap());
        assert_ne!(padded.bytes_per_row(), 16 * 4);
        assert_eq!(tight.bytes_per_row(), 16 * 4);
        let words: Vec<u32> = (0..16 * 8).collect();
        assert!(draw_into(&padded, false, |pixels| pixels.copy_from_slice(&words)));
        assert_eq!(contents(&padded), words);
        assert!(copy(&padded, &tight), "from padded rows");
        assert_eq!(contents(&tight), words);
        assert!(draw_into(&tight, true, |pixels| pixels.fill(7)));
        assert!(copy(&tight, &padded), "into padded rows");
        assert_eq!(contents(&padded), [7; 16 * 8]);
        // a 615-point window at 2x has rows of 4920 bytes, which a frame's surface aligns as
        // IOSurface asks, padding them on Apple silicon
        let mut surfaces = Surfaces::new();
        let first = surfaces.free((1230, 3)).unwrap();
        // SAFETY: a constant string IOSurface defines
        let row = IOSurfaceRef::align_property(unsafe { kIOSurfaceBytesPerRow }, 1230 * 4);
        assert_eq!(surfaces.get(first).bytes_per_row(), row);
        let words: Vec<u32> = (0..1230 * 3).collect();
        assert!(draw_into(surfaces.get(first), false, |pixels| pixels
            .copy_from_slice(&words)));
        assert_eq!(contents(surfaces.get(first)), words);
    }

    #[test]
    fn pixels_are_lent_one_surface_at_a_time() {
        let (one, other) = (bgra(16, 8, 64).unwrap(), bgra(16, 8, 64).unwrap());
        // a callback that reaches for pixels again, of the same surface or another, gets none
        assert!(draw_into(&one, true, |_| {
            assert!(!draw_into(&one, true, |_| {}));
            assert!(!copy(&other, &one));
        }));
        // and once it is done, they are lent again
        assert!(draw_into(&one, true, |_| {}));
    }

    #[test]
    fn a_copy_onto_itself_or_another_size_says_so_and_leaves_it_as_it_was() {
        let (one, other) = (bgra(16, 8, 64).unwrap(), bgra(16, 8, 64).unwrap());
        let words: Vec<u32> = (0..16 * 8).collect();
        assert!(draw_into(&one, true, |pixels| pixels.copy_from_slice(&words)));
        assert!(draw_into(&other, true, |pixels| pixels.fill(7)));
        assert!(!copy(&one, &one), "onto itself");
        assert_eq!(contents(&one), words);
        assert!(!copy(&bgra(8, 8, 32).unwrap(), &other), "another size");
        assert_eq!(contents(&other), [7; 16 * 8]);
    }

    #[test]
    fn the_canvas_words_are_the_colors_the_image_shows() {
        // two rows: opaque 0x123456 and half-transparent premultiplied red, then white and black
        let pixels = vec![0xff12_3456, 0x8080_0000, 0xffff_ffff, 0xff00_0000];
        let image = image(pixels, 2).unwrap();
        assert_eq!(
            (CGImage::width(Some(&image)), CGImage::height(Some(&image))),
            (2, 2)
        );
        assert_eq!(
            rgba(&image),
            [
                0x12, 0x34, 0x56, 0xff, 0x80, 0, 0, 0x80, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0xff
            ]
        );
        // the second row alone, the bar's rows of a frame
        let bar = rows(&image, 1, 1).unwrap();
        assert_eq!(rgba(&bar), [0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0xff]);
        assert!(super::image(vec![0; 3], 2).is_none(), "not whole rows");
        assert!(super::image(Vec::new(), 2).is_none());
    }
}
