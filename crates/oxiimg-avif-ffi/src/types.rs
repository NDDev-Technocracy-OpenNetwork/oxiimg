use crate::error::AvifFfiError;

/// Default maximum width or height allowed when encoding or decoding AVIF images.
pub const MAX_IMAGE_DIMENSION: u32 = 32_768;

/// Default maximum pixel count (`width * height`) allowed when encoding or decoding AVIF images.
pub const MAX_IMAGE_PIXELS: u64 = 128_000_000;

/// Pixel channel layout of an 8-bit input or output image buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelLayout {
    /// 8-bit monochrome grayscale (1 byte per pixel).
    Gray8,
    /// 8-bit interleaved RGB (3 bytes per pixel).
    Rgb8,
    /// 8-bit interleaved RGBA with straight alpha (4 bytes per pixel).
    Rgba8,
}

impl PixelLayout {
    /// Returns the number of bytes per pixel for this layout.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }
}

/// Validated borrowed view of an 8-bit pixel buffer.
///
/// Construction guarantees non-zero dimensions, safety cap compliance, a valid row stride,
/// and sufficient backing bytes for all rows.
#[derive(Debug, Clone, Copy)]
pub struct RawImageView<'a> {
    bytes: &'a [u8],
    width: u32,
    height: u32,
    stride: usize,
    layout: PixelLayout,
}

impl<'a> RawImageView<'a> {
    /// Creates a validated view with an explicit row stride in bytes.
    ///
    /// # Errors
    ///
    /// Returns [`AvifFfiError`] if dimensions are zero, exceed safety limits,
    /// `stride` is smaller than `width * bytes_per_pixel` or exceeds `u32::MAX`,
    /// or `bytes` is shorter than `stride * height`.
    pub fn new(
        bytes: &'a [u8],
        width: u32,
        height: u32,
        stride: usize,
        layout: PixelLayout,
    ) -> Result<Self, AvifFfiError> {
        if width == 0 || height == 0 {
            return Err(AvifFfiError::InvalidDimensions { width, height });
        }
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION || pixels > MAX_IMAGE_PIXELS
        {
            return Err(AvifFfiError::DimensionsExceedLimit {
                width,
                height,
                max_dimension: MAX_IMAGE_DIMENSION,
                max_pixels: MAX_IMAGE_PIXELS,
            });
        }
        let min_stride = (width as usize)
            .checked_mul(layout.bytes_per_pixel())
            .ok_or(AvifFfiError::InvalidStride {
                stride,
                min_stride: usize::MAX,
            })?;
        if stride < min_stride || u32::try_from(stride).is_err() {
            return Err(AvifFfiError::InvalidStride { stride, min_stride });
        }
        let required_bytes = if height == 1 {
            min_stride
        } else {
            let leading =
                stride
                    .checked_mul((height as usize) - 1)
                    .ok_or(AvifFfiError::BufferTooSmall {
                        expected: usize::MAX,
                        actual: bytes.len(),
                    })?;
            leading
                .checked_add(min_stride)
                .ok_or(AvifFfiError::BufferTooSmall {
                    expected: usize::MAX,
                    actual: bytes.len(),
                })?
        };
        if bytes.len() < required_bytes {
            return Err(AvifFfiError::BufferTooSmall {
                expected: required_bytes,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            bytes,
            width,
            height,
            stride,
            layout,
        })
    }

    /// Creates a validated view for a tightly packed buffer (`stride == width * bytes_per_pixel`).
    ///
    /// # Errors
    ///
    /// Returns [`AvifFfiError`] if dimensions are invalid or the buffer is too small.
    pub fn from_packed(
        bytes: &'a [u8],
        width: u32,
        height: u32,
        layout: PixelLayout,
    ) -> Result<Self, AvifFfiError> {
        let stride = (width as usize)
            .checked_mul(layout.bytes_per_pixel())
            .ok_or(AvifFfiError::InvalidStride {
                stride: usize::MAX,
                min_stride: usize::MAX,
            })?;
        Self::new(bytes, width, height, stride, layout)
    }

    /// Returns the backing pixel slice.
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

    /// Returns the pixel layout.
    #[must_use]
    pub const fn layout(&self) -> PixelLayout {
        self.layout
    }
}

/// YUV chroma subsampling format for AVIF encoding and decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum YuvFormat {
    /// Monochrome luma-only (`YUV 4:0:0`).
    Yuv400,
    /// 4:2:0 chroma subsampling.
    #[default]
    Yuv420,
    /// 4:2:2 horizontal chroma subsampling.
    Yuv422,
    /// Full-resolution 4:4:4 chroma.
    Yuv444,
}

/// Sample bit depth for AVIF encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BitDepth {
    /// 8 bits per channel.
    #[default]
    Bits8,
    /// 10 bits per channel.
    Bits10,
}

impl BitDepth {
    /// Returns the numeric bit depth (`8` or `10`).
    #[must_use]
    pub const fn bits(self) -> u32 {
        match self {
            Self::Bits8 => 8,
            Self::Bits10 => 10,
        }
    }
}

/// Still-image distortion tuning mode passed to `libaom` via `tune=<mode>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AvifTune {
    /// Perceptual image-quality tuning (`tune=iq`, available in `libaom` 3.14+).
    Iq,
    /// Direct SSIMULACRA2 tuning (`tune=ssimulacra2`, available in `libaom` 3.15+).
    Ssimulacra2,
    /// Classic SSIM tuning (`tune=ssim`).
    Ssim,
    /// PSNR distortion tuning (`tune=psnr`).
    Psnr,
}

impl AvifTune {
    /// Returns the exact option value accepted by `libaom` for `tune`.
    #[must_use]
    pub const fn as_aom_str(self) -> &'static str {
        match self {
            Self::Iq => "iq",
            Self::Ssimulacra2 => "ssimulacra2",
            Self::Ssim => "ssim",
            Self::Psnr => "psnr",
        }
    }
}

/// YUV signal range (limited studio range vs full range).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorRange {
    /// Limited video range (`16..=235` for 8-bit luma).
    Limited,
    /// Full range (`0..=255` for 8-bit luma).
    #[default]
    Full,
}

/// Coding-independent code points (CICP) color metadata for AVIF streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cicp {
    /// ISO/IEC 23091-2 color primaries (`1` = BT.709 / sRGB).
    pub color_primaries: u16,
    /// ISO/IEC 23091-2 transfer characteristics (`13` = sRGB).
    pub transfer_characteristics: u16,
    /// ISO/IEC 23091-2 matrix coefficients (`1` = BT.709, `6` = BT.601).
    pub matrix_coefficients: u16,
    /// YUV sample range.
    pub range: ColorRange,
}

impl Cicp {
    /// Standard full-range sRGB / BT.709 color signaling.
    #[must_use]
    pub const fn srgb() -> Self {
        Self {
            color_primaries: 1,
            transfer_characteristics: 13,
            matrix_coefficients: 1,
            range: ColorRange::Full,
        }
    }
}

impl Default for Cicp {
    fn default() -> Self {
        Self::srgb()
    }
}

/// Optional container metadata preserved during AVIF encoding or extracted on decode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageMetadata {
    /// Raw ICC color profile bytes.
    pub icc: Option<Vec<u8>>,
    /// Raw EXIF metadata bytes (TIFF header payload).
    pub exif: Option<Vec<u8>>,
    /// Raw XMP XML metadata bytes.
    pub xmp: Option<Vec<u8>>,
    /// Optional CICP color signaling. When `None` on encode, defaults to [`Cicp::srgb`].
    pub cicp: Option<Cicp>,
}

/// Configuration for encoding an image into AVIF via `libavif` + `libaom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvifEncodeConfig {
    /// Color quality (`0..=100`, where `100` is lossless).
    pub quality: u8,
    /// Alpha plane quality (`0..=100`, where `100` is lossless).
    pub quality_alpha: u8,
    /// Encoder speed preset (`0..=10`, where `0` is slowest/highest efficiency and `10` is fastest).
    pub speed: u8,
    /// Log2 of horizontal tile rows (`0..=6`; default `1` for `2x2` tiling).
    pub tile_rows_log2: u8,
    /// Log2 of vertical tile columns (`0..=6`; default `1` for `2x2` tiling).
    pub tile_cols_log2: u8,
    /// Let `libavif` pick tiling automatically instead of using explicit `tile_*_log2`.
    pub auto_tiling: bool,
    /// YUV chroma subsampling format.
    pub chroma: YuvFormat,
    /// Output sample bit depth (`8` or `10`).
    pub bit_depth: BitDepth,
    /// Optional `libaom` perceptual tuning mode (default `Some(AvifTune::Iq)`).
    pub tune: Option<AvifTune>,
    /// Optional `libaom` sharpness bias (`0..=7`).
    pub sharpness: Option<u8>,
    /// Optional `libaom` quantization matrix toggle (`enable-qm=0|1`).
    pub enable_qm: Option<bool>,
    /// Worker threads (`0` chooses a bounded default automatically).
    pub threads: usize,
    /// Additional raw `libaom` codec-specific key-value options forwarded after structured options.
    pub codec_options: Vec<(String, String)>,
    /// Optional ICC, EXIF, XMP, and CICP metadata.
    pub metadata: ImageMetadata,
}

impl Default for AvifEncodeConfig {
    fn default() -> Self {
        Self {
            quality: 70,
            quality_alpha: 85,
            speed: 6,
            tile_rows_log2: 1,
            tile_cols_log2: 1,
            auto_tiling: false,
            chroma: YuvFormat::Yuv420,
            bit_depth: BitDepth::Bits8,
            tune: Some(AvifTune::Iq),
            sharpness: None,
            enable_qm: None,
            threads: 0,
            codec_options: Vec::new(),
            metadata: ImageMetadata::default(),
        }
    }
}

impl AvifEncodeConfig {
    /// Validates every encoder parameter before invoking native FFI.
    ///
    /// # Errors
    ///
    /// Returns [`AvifFfiError::InvalidParameter`] or [`AvifFfiError::InteriorNul`] if any
    /// setting is out of bounds or contains NUL bytes.
    pub fn validate(&self) -> Result<(), AvifFfiError> {
        if self.quality > 100 {
            return Err(AvifFfiError::InvalidParameter {
                name: "quality",
                detail: format!("{} is out of range 0..=100", self.quality),
            });
        }
        if self.quality_alpha > 100 {
            return Err(AvifFfiError::InvalidParameter {
                name: "quality_alpha",
                detail: format!("{} is out of range 0..=100", self.quality_alpha),
            });
        }
        if self.speed > 10 {
            return Err(AvifFfiError::InvalidParameter {
                name: "speed",
                detail: format!("{} is out of range 0..=10", self.speed),
            });
        }
        if self.tile_rows_log2 > 6 {
            return Err(AvifFfiError::InvalidParameter {
                name: "tile_rows_log2",
                detail: format!("{} is out of range 0..=6", self.tile_rows_log2),
            });
        }
        if self.tile_cols_log2 > 6 {
            return Err(AvifFfiError::InvalidParameter {
                name: "tile_cols_log2",
                detail: format!("{} is out of range 0..=6", self.tile_cols_log2),
            });
        }
        if let Some(sharpness) = self.sharpness
            && sharpness > 7
        {
            return Err(AvifFfiError::InvalidParameter {
                name: "sharpness",
                detail: format!("{sharpness} is out of range 0..=7"),
            });
        }
        for (key, value) in &self.codec_options {
            if key.is_empty() {
                return Err(AvifFfiError::InvalidParameter {
                    name: "codec_options",
                    detail: "codec option key must not be empty".to_owned(),
                });
            }
            if key.as_bytes().contains(&0) {
                return Err(AvifFfiError::InteriorNul {
                    name: "codec_options.key".to_owned(),
                });
            }
            if value.as_bytes().contains(&0) {
                return Err(AvifFfiError::InteriorNul {
                    name: format!("codec_options[{key}]"),
                });
            }
        }
        Ok(())
    }
}

/// Safety caps enforced when decoding untrusted AVIF bitstreams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeLimits {
    /// Maximum allowed image width or height in pixels.
    pub max_dimension: u32,
    /// Maximum allowed total pixels (`width * height`).
    pub max_pixels: u64,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_dimension: MAX_IMAGE_DIMENSION,
            max_pixels: MAX_IMAGE_PIXELS,
        }
    }
}

/// Decoded AVIF image in tightly packed 8-bit `Rgb8` or `Rgba8` layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedAvif {
    /// Tightly packed 8-bit `Rgb8` (when `!has_alpha`) or `Rgba8` (when `has_alpha`) pixel bytes.
    pub bytes: Vec<u8>,
    /// Decoded width in pixels.
    pub width: u32,
    /// Decoded height in pixels.
    pub height: u32,
    /// Whether the decoded AVIF image carried an alpha plane.
    pub has_alpha: bool,
    /// Encoded bitstream bit depth (`8`, `10`, or `12`).
    pub bit_depth: u8,
    /// Decoded YUV subsampling format.
    pub yuv_format: YuvFormat,
    /// Container metadata extracted from the AVIF stream.
    pub metadata: ImageMetadata,
}

impl DecodedAvif {
    /// Returns the pixel layout of [`Self::bytes`].
    #[must_use]
    pub const fn pixel_layout(&self) -> PixelLayout {
        if self.has_alpha {
            PixelLayout::Rgba8
        } else {
            PixelLayout::Rgb8
        }
    }
}
