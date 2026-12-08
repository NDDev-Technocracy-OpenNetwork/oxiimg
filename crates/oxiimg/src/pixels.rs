use std::borrow::Cow;

use image::{DynamicImage, GrayImage, RgbImage, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::error::OxiimgError;

/// Maximum width or height accepted by core image views, buffers, and decoders.
pub const MAX_IMAGE_DIMENSION: u32 = oxiimg_avif_ffi::MAX_IMAGE_DIMENSION;

/// Maximum pixel count (`width * height`) accepted by core image views, buffers, and decoders.
pub const MAX_IMAGE_PIXELS: u64 = oxiimg_avif_ffi::MAX_IMAGE_PIXELS;

pub(crate) fn check_image_limits(width: u32, height: u32) -> Result<(), OxiimgError> {
    if width == 0 || height == 0 {
        return Err(OxiimgError::InvalidDimensions { width, height });
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION || pixels > MAX_IMAGE_PIXELS {
        return Err(OxiimgError::ResourceLimit(format!(
            "image dimensions {width}x{height} ({pixels} px) exceed limit (max dimension {MAX_IMAGE_DIMENSION}, max pixels {MAX_IMAGE_PIXELS})"
        )));
    }
    Ok(())
}

/// Pixel channel layout for borrowed and owned 8-bit image buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    /// 8-bit monochrome grayscale (1 byte per pixel).
    Gray8,
    /// 8-bit interleaved RGB (3 bytes per pixel).
    Rgb8,
    /// 8-bit interleaved RGBA with straight alpha (4 bytes per pixel).
    Rgba8,
}

impl PixelFormat {
    /// Returns the number of bytes per pixel.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }

    pub(crate) const fn to_ffi_layout(self) -> oxiimg_avif_ffi::PixelLayout {
        match self {
            Self::Gray8 => oxiimg_avif_ffi::PixelLayout::Gray8,
            Self::Rgb8 => oxiimg_avif_ffi::PixelLayout::Rgb8,
            Self::Rgba8 => oxiimg_avif_ffi::PixelLayout::Rgba8,
        }
    }
}

/// Zero-copy borrowed view of an 8-bit pixel buffer.
///
/// Designed as a dependency-free raw-pixel composition seam that callers can pass directly
/// into encoding, classification, resizing, or external image-processing crates without copies.
#[derive(Debug, Clone, Copy)]
pub struct ImageView<'a> {
    bytes: &'a [u8],
    width: u32,
    height: u32,
    stride: usize,
    format: PixelFormat,
}

impl<'a> ImageView<'a> {
    /// Creates a validated view with an explicit row stride in bytes.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions are zero, stride is smaller than
    /// `width * bytes_per_pixel`, or `bytes` is too short for `height` rows.
    pub fn new(
        bytes: &'a [u8],
        width: u32,
        height: u32,
        stride: usize,
        format: PixelFormat,
    ) -> Result<Self, OxiimgError> {
        check_image_limits(width, height)?;
        let min_stride = (width as usize)
            .checked_mul(format.bytes_per_pixel())
            .ok_or(OxiimgError::InvalidStride {
                stride,
                min_stride: usize::MAX,
            })?;
        if stride < min_stride {
            return Err(OxiimgError::InvalidStride { stride, min_stride });
        }
        let required = if height == 1 {
            min_stride
        } else {
            let leading =
                stride
                    .checked_mul((height as usize) - 1)
                    .ok_or(OxiimgError::BufferTooSmall {
                        expected: usize::MAX,
                        actual: bytes.len(),
                    })?;
            leading
                .checked_add(min_stride)
                .ok_or(OxiimgError::BufferTooSmall {
                    expected: usize::MAX,
                    actual: bytes.len(),
                })?
        };
        if bytes.len() < required {
            return Err(OxiimgError::BufferTooSmall {
                expected: required,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            bytes,
            width,
            height,
            stride,
            format,
        })
    }

    /// Creates a validated view for a tightly packed buffer (`stride == width * bytes_per_pixel`).
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions are zero or `bytes` is too short.
    pub fn from_packed(
        bytes: &'a [u8],
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<Self, OxiimgError> {
        let stride = (width as usize)
            .checked_mul(format.bytes_per_pixel())
            .ok_or(OxiimgError::InvalidStride {
                stride: usize::MAX,
                min_stride: usize::MAX,
            })?;
        Self::new(bytes, width, height, stride, format)
    }

    /// Returns the underlying pixel slice.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Returns the image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the row stride in bytes.
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// Returns the pixel channel format.
    #[must_use]
    pub const fn format(&self) -> PixelFormat {
        self.format
    }

    /// Returns the active pixel bytes of row `y` (`width * bytes_per_pixel` bytes).
    ///
    /// # Panics
    ///
    /// Panics if `y >= self.height()`.
    #[must_use]
    pub fn row(&self, y: u32) -> &'a [u8] {
        assert!(
            y < self.height,
            "row index {y} out of bounds ({})",
            self.height
        );
        let row_bytes = (self.width as usize) * self.format.bytes_per_pixel();
        let start = (y as usize) * self.stride;
        &self.bytes[start..start + row_bytes]
    }

    /// Returns `true` when rows are tightly packed with no padding bytes.
    #[must_use]
    pub const fn is_packed(&self) -> bool {
        self.stride == (self.width as usize) * self.format.bytes_per_pixel()
    }

    /// Returns tightly packed pixel bytes, borrowing zero-copy when already packed.
    #[must_use]
    pub fn to_packed_bytes(&self) -> Cow<'a, [u8]> {
        let row_bytes = (self.width as usize) * self.format.bytes_per_pixel();
        let expected = row_bytes * (self.height as usize);
        if self.is_packed() && self.bytes.len() == expected {
            return Cow::Borrowed(self.bytes);
        }
        if self.is_packed() {
            return Cow::Borrowed(&self.bytes[..expected]);
        }
        let mut out = Vec::with_capacity(expected);
        for y in 0..self.height {
            out.extend_from_slice(self.row(y));
        }
        Cow::Owned(out)
    }

    /// Narrows this view to an [`Rgb8View`] if its format is [`PixelFormat::Rgb8`].
    #[must_use]
    pub const fn as_rgb8_view(&self) -> Option<Rgb8View<'a>> {
        if matches!(self.format, PixelFormat::Rgb8) {
            Some(Rgb8View(*self))
        } else {
            None
        }
    }

    /// Narrows this view to an [`Rgba8View`] if its format is [`PixelFormat::Rgba8`].
    #[must_use]
    pub const fn as_rgba8_view(&self) -> Option<Rgba8View<'a>> {
        if matches!(self.format, PixelFormat::Rgba8) {
            Some(Rgba8View(*self))
        } else {
            None
        }
    }

    /// Narrows this view to a [`Gray8View`] if its format is [`PixelFormat::Gray8`].
    #[must_use]
    pub const fn as_gray8_view(&self) -> Option<Gray8View<'a>> {
        if matches!(self.format, PixelFormat::Gray8) {
            Some(Gray8View(*self))
        } else {
            None
        }
    }

    /// Converts this view into a tightly packed [`PixelFormat::Rgb8`] buffer.
    #[must_use]
    pub fn to_rgb8_buffer(&self) -> PixelBuffer {
        let pixel_count = (self.width as usize).saturating_mul(self.height as usize);
        let mut out = Vec::with_capacity(pixel_count.saturating_mul(3));
        match self.format {
            PixelFormat::Rgb8 => {
                for y in 0..self.height {
                    out.extend_from_slice(self.row(y));
                }
            }
            PixelFormat::Gray8 => {
                for y in 0..self.height {
                    for &g in self.row(y) {
                        out.extend_from_slice(&[g, g, g]);
                    }
                }
            }
            PixelFormat::Rgba8 => {
                for y in 0..self.height {
                    for px in self.row(y).as_chunks::<4>().0 {
                        out.extend_from_slice(&[px[0], px[1], px[2]]);
                    }
                }
            }
        }
        PixelBuffer {
            bytes: out,
            width: self.width,
            height: self.height,
            format: PixelFormat::Rgb8,
        }
    }

    /// Converts this view into a tightly packed [`PixelFormat::Rgba8`] buffer.
    #[must_use]
    pub fn to_rgba8_buffer(&self) -> PixelBuffer {
        let pixel_count = (self.width as usize).saturating_mul(self.height as usize);
        let mut out = Vec::with_capacity(pixel_count.saturating_mul(4));
        match self.format {
            PixelFormat::Rgba8 => {
                for y in 0..self.height {
                    out.extend_from_slice(self.row(y));
                }
            }
            PixelFormat::Rgb8 => {
                for y in 0..self.height {
                    for px in self.row(y).as_chunks::<3>().0 {
                        out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                    }
                }
            }
            PixelFormat::Gray8 => {
                for y in 0..self.height {
                    for &g in self.row(y) {
                        out.extend_from_slice(&[g, g, g, 255]);
                    }
                }
            }
        }
        PixelBuffer {
            bytes: out,
            width: self.width,
            height: self.height,
            format: PixelFormat::Rgba8,
        }
    }

    /// Converts this view into a tightly packed [`PixelFormat::Gray8`] buffer using BT.709 luma.
    #[must_use]
    pub fn to_gray8_buffer(&self) -> PixelBuffer {
        let pixel_count = (self.width as usize).saturating_mul(self.height as usize);
        let mut out = Vec::with_capacity(pixel_count);
        match self.format {
            PixelFormat::Gray8 => {
                for y in 0..self.height {
                    out.extend_from_slice(self.row(y));
                }
            }
            PixelFormat::Rgb8 => {
                for y in 0..self.height {
                    for px in self.row(y).as_chunks::<3>().0 {
                        out.push(rgb_to_luma(px[0], px[1], px[2]));
                    }
                }
            }
            PixelFormat::Rgba8 => {
                for y in 0..self.height {
                    for px in self.row(y).as_chunks::<4>().0 {
                        out.push(rgb_to_luma(px[0], px[1], px[2]));
                    }
                }
            }
        }
        PixelBuffer {
            bytes: out,
            width: self.width,
            height: self.height,
            format: PixelFormat::Gray8,
        }
    }

    pub(crate) fn to_ffi_view(self) -> Result<oxiimg_avif_ffi::RawImageView<'a>, OxiimgError> {
        oxiimg_avif_ffi::RawImageView::new(
            self.bytes,
            self.width,
            self.height,
            self.stride,
            self.format.to_ffi_layout(),
        )
        .map_err(OxiimgError::from)
    }
}

/// Zero-copy borrowed view guaranteed to be 8-bit RGB (`3` bytes per pixel).
#[derive(Debug, Clone, Copy)]
pub struct Rgb8View<'a>(ImageView<'a>);

impl<'a> Rgb8View<'a> {
    /// Creates a validated RGB8 view with explicit row stride.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions, stride, or slice length are invalid.
    pub fn new(
        bytes: &'a [u8],
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<Self, OxiimgError> {
        Ok(Self(ImageView::new(
            bytes,
            width,
            height,
            stride,
            PixelFormat::Rgb8,
        )?))
    }

    /// Creates a validated tightly packed RGB8 view.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions or slice length are invalid.
    pub fn from_packed(bytes: &'a [u8], width: u32, height: u32) -> Result<Self, OxiimgError> {
        Ok(Self(ImageView::from_packed(
            bytes,
            width,
            height,
            PixelFormat::Rgb8,
        )?))
    }

    /// Returns the underlying generic [`ImageView`].
    #[must_use]
    pub const fn as_image_view(&self) -> ImageView<'a> {
        self.0
    }

    /// Returns the backing bytes.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.0.bytes()
    }

    /// Returns the width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.0.width()
    }

    /// Returns the height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.0.height()
    }

    /// Returns the row stride in bytes.
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.0.stride()
    }
}

impl<'a> From<Rgb8View<'a>> for ImageView<'a> {
    fn from(view: Rgb8View<'a>) -> Self {
        view.0
    }
}

/// Zero-copy borrowed view guaranteed to be 8-bit RGBA (`4` bytes per pixel).
#[derive(Debug, Clone, Copy)]
pub struct Rgba8View<'a>(ImageView<'a>);

impl<'a> Rgba8View<'a> {
    /// Creates a validated RGBA8 view with explicit row stride.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions, stride, or slice length are invalid.
    pub fn new(
        bytes: &'a [u8],
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<Self, OxiimgError> {
        Ok(Self(ImageView::new(
            bytes,
            width,
            height,
            stride,
            PixelFormat::Rgba8,
        )?))
    }

    /// Creates a validated tightly packed RGBA8 view.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions or slice length are invalid.
    pub fn from_packed(bytes: &'a [u8], width: u32, height: u32) -> Result<Self, OxiimgError> {
        Ok(Self(ImageView::from_packed(
            bytes,
            width,
            height,
            PixelFormat::Rgba8,
        )?))
    }

    /// Returns the underlying generic [`ImageView`].
    #[must_use]
    pub const fn as_image_view(&self) -> ImageView<'a> {
        self.0
    }

    /// Returns the backing bytes.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.0.bytes()
    }

    /// Returns the width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.0.width()
    }

    /// Returns the height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.0.height()
    }

    /// Returns the row stride in bytes.
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.0.stride()
    }
}

impl<'a> From<Rgba8View<'a>> for ImageView<'a> {
    fn from(view: Rgba8View<'a>) -> Self {
        view.0
    }
}

/// Zero-copy borrowed view guaranteed to be 8-bit grayscale (`1` byte per pixel).
#[derive(Debug, Clone, Copy)]
pub struct Gray8View<'a>(ImageView<'a>);

impl<'a> Gray8View<'a> {
    /// Creates a validated Gray8 view with explicit row stride.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions, stride, or slice length are invalid.
    pub fn new(
        bytes: &'a [u8],
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<Self, OxiimgError> {
        Ok(Self(ImageView::new(
            bytes,
            width,
            height,
            stride,
            PixelFormat::Gray8,
        )?))
    }

    /// Creates a validated tightly packed Gray8 view.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions or slice length are invalid.
    pub fn from_packed(bytes: &'a [u8], width: u32, height: u32) -> Result<Self, OxiimgError> {
        Ok(Self(ImageView::from_packed(
            bytes,
            width,
            height,
            PixelFormat::Gray8,
        )?))
    }

    /// Returns the underlying generic [`ImageView`].
    #[must_use]
    pub const fn as_image_view(&self) -> ImageView<'a> {
        self.0
    }

    /// Returns the backing bytes.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.0.bytes()
    }

    /// Returns the width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.0.width()
    }

    /// Returns the height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.0.height()
    }

    /// Returns the row stride in bytes.
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.0.stride()
    }
}

impl<'a> From<Gray8View<'a>> for ImageView<'a> {
    fn from(view: Gray8View<'a>) -> Self {
        view.0
    }
}

/// Owned, tightly packed 8-bit pixel buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelBuffer {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    format: PixelFormat,
}

impl PixelBuffer {
    /// Creates a validated tightly packed [`PixelBuffer`].
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if dimensions are zero or `bytes.len()` does not match
    /// `width * height * format.bytes_per_pixel()`.
    pub fn new(
        bytes: Vec<u8>,
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<Self, OxiimgError> {
        check_image_limits(width, height)?;
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(format.bytes_per_pixel()))
            .ok_or(OxiimgError::BufferTooSmall {
                expected: usize::MAX,
                actual: bytes.len(),
            })?;
        if bytes.len() != expected {
            return Err(OxiimgError::BufferTooSmall {
                expected,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            bytes,
            width,
            height,
            format,
        })
    }

    /// Converts an [`image::DynamicImage`] into an owned [`PixelBuffer`].
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError::InvalidDimensions`] if the image has zero width or height.
    pub fn from_dynamic_image(img: DynamicImage) -> Result<Self, OxiimgError> {
        match img {
            DynamicImage::ImageLuma8(gray) => {
                let (w, h) = gray.dimensions();
                Self::new(gray.into_raw(), w, h, PixelFormat::Gray8)
            }
            DynamicImage::ImageRgb8(rgb) => {
                let (w, h) = rgb.dimensions();
                Self::new(rgb.into_raw(), w, h, PixelFormat::Rgb8)
            }
            DynamicImage::ImageRgba8(rgba) => {
                let (w, h) = rgba.dimensions();
                Self::new(rgba.into_raw(), w, h, PixelFormat::Rgba8)
            }
            other if other.color().has_alpha() => {
                let rgba = other.to_rgba8();
                let (w, h) = rgba.dimensions();
                Self::new(rgba.into_raw(), w, h, PixelFormat::Rgba8)
            }
            other => {
                let rgb = other.to_rgb8();
                let (w, h) = rgb.dimensions();
                Self::new(rgb.into_raw(), w, h, PixelFormat::Rgb8)
            }
        }
    }

    /// Converts this buffer into an [`image::DynamicImage`].
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError::BufferTooSmall`] if the buffer length does not match dimensions.
    pub fn to_dynamic_image(&self) -> Result<DynamicImage, OxiimgError> {
        let expected =
            (self.width as usize) * (self.height as usize) * self.format.bytes_per_pixel();
        match self.format {
            PixelFormat::Gray8 => GrayImage::from_raw(self.width, self.height, self.bytes.clone())
                .map(DynamicImage::ImageLuma8)
                .ok_or(OxiimgError::BufferTooSmall {
                    expected,
                    actual: self.bytes.len(),
                }),
            PixelFormat::Rgb8 => RgbImage::from_raw(self.width, self.height, self.bytes.clone())
                .map(DynamicImage::ImageRgb8)
                .ok_or(OxiimgError::BufferTooSmall {
                    expected,
                    actual: self.bytes.len(),
                }),
            PixelFormat::Rgba8 => RgbaImage::from_raw(self.width, self.height, self.bytes.clone())
                .map(DynamicImage::ImageRgba8)
                .ok_or(OxiimgError::BufferTooSmall {
                    expected,
                    actual: self.bytes.len(),
                }),
        }
    }

    /// Borrows this buffer as a zero-copy [`ImageView`].
    #[must_use]
    pub fn as_view(&self) -> ImageView<'_> {
        ImageView {
            bytes: &self.bytes,
            width: self.width,
            height: self.height,
            stride: (self.width as usize) * self.format.bytes_per_pixel(),
            format: self.format,
        }
    }

    /// Borrows as an [`Rgb8View`] if this buffer is [`PixelFormat::Rgb8`].
    #[must_use]
    pub fn as_rgb8_view(&self) -> Option<Rgb8View<'_>> {
        self.as_view().as_rgb8_view()
    }

    /// Borrows as an [`Rgba8View`] if this buffer is [`PixelFormat::Rgba8`].
    #[must_use]
    pub fn as_rgba8_view(&self) -> Option<Rgba8View<'_>> {
        self.as_view().as_rgba8_view()
    }

    /// Borrows as a [`Gray8View`] if this buffer is [`PixelFormat::Gray8`].
    #[must_use]
    pub fn as_gray8_view(&self) -> Option<Gray8View<'_>> {
        self.as_view().as_gray8_view()
    }

    /// Returns a tightly packed [`PixelFormat::Rgb8`] buffer.
    #[must_use]
    pub fn to_rgb8(&self) -> Self {
        if matches!(self.format, PixelFormat::Rgb8) {
            self.clone()
        } else {
            self.as_view().to_rgb8_buffer()
        }
    }

    /// Returns a tightly packed [`PixelFormat::Rgba8`] buffer.
    #[must_use]
    pub fn to_rgba8(&self) -> Self {
        if matches!(self.format, PixelFormat::Rgba8) {
            self.clone()
        } else {
            self.as_view().to_rgba8_buffer()
        }
    }

    /// Returns a tightly packed [`PixelFormat::Gray8`] buffer.
    #[must_use]
    pub fn to_gray8(&self) -> Self {
        if matches!(self.format, PixelFormat::Gray8) {
            self.clone()
        } else {
            self.as_view().to_gray8_buffer()
        }
    }

    /// Returns the tightly packed pixel slice.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consumes the buffer and returns the underlying byte vector.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Returns image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the pixel format.
    #[must_use]
    pub const fn format(&self) -> PixelFormat {
        self.format
    }
}

/// Computes BT.709 integer luma (`0..=255`) from 8-bit RGB channels.
#[must_use]
pub(crate) const fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    (((54u32 * (r as u32)) + (183u32 * (g as u32)) + (19u32 * (b as u32)) + 128u32) >> 8) as u8
}
