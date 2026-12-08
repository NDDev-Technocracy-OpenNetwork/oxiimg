use oxiimg_avif_ffi::{
    AvifEncodeConfig, AvifTune, BitDepth, ImageMetadata, YuvFormat, decode_avif, encode_avif,
};

use crate::codecs::AvifCodec;
use crate::error::OxiimgError;
use crate::pixels::{ImageView, PixelBuffer, PixelFormat};

/// Parameters passed to an [`AvifCodec`] implementation.
#[derive(Debug, Clone)]
pub struct AvifParams {
    /// Quality (`0..=100`).
    pub quality: u8,
    /// Alpha quality (`0..=100`).
    pub quality_alpha: u8,
    /// Speed preset (`0..=10`).
    pub speed: u8,
    /// Explicit tile grid `(tile_rows_log2, tile_cols_log2)` or `None` for auto-tiling.
    pub tile_grid: Option<(u8, u8)>,
    /// YUV subsampling format.
    pub chroma: YuvFormat,
    /// Sample bit depth (`8` or `10`).
    pub bit_depth: BitDepth,
    /// Perceptual tuning mode (default `Some(AvifTune::Iq)`).
    pub tune: Option<AvifTune>,
    /// Optional sharpness override (`0..=7`).
    pub sharpness: Option<u8>,
    /// Optional quantization matrix toggle.
    pub enable_qm: Option<bool>,
    /// Worker thread count (`0` for auto).
    pub threads: usize,
    /// Optional container metadata.
    pub metadata: ImageMetadata,
}

impl Default for AvifParams {
    fn default() -> Self {
        Self {
            quality: 70,
            quality_alpha: 85,
            speed: 6,
            tile_grid: Some((1, 1)),
            chroma: YuvFormat::Yuv420,
            bit_depth: BitDepth::Bits8,
            tune: Some(AvifTune::Iq),
            sharpness: None,
            enable_qm: None,
            threads: 0,
            metadata: ImageMetadata::default(),
        }
    }
}

/// Default AVIF backend backed by the isolated `oxiimg-avif-ffi` crate (`libavif` + `libaom`).
#[derive(Debug, Clone, Copy, Default)]
pub struct AvifBackend;

impl AvifCodec for AvifBackend {
    fn encode(&self, view: ImageView<'_>, params: &AvifParams) -> Result<Vec<u8>, OxiimgError> {
        let ffi_view = view.to_ffi_view()?;
        let (tile_rows_log2, tile_cols_log2, auto_tiling) = match params.tile_grid {
            Some((r, c)) => (r, c, false),
            None => (0, 0, true),
        };
        let cfg = AvifEncodeConfig {
            quality: params.quality,
            quality_alpha: params.quality_alpha,
            speed: params.speed,
            tile_rows_log2,
            tile_cols_log2,
            auto_tiling,
            chroma: params.chroma,
            bit_depth: params.bit_depth,
            tune: params.tune,
            sharpness: params.sharpness,
            enable_qm: params.enable_qm,
            threads: params.threads,
            codec_options: Vec::new(),
            metadata: params.metadata.clone(),
        };
        encode_avif(ffi_view, &cfg).map_err(OxiimgError::from)
    }

    fn decode(&self, bytes: &[u8]) -> Result<PixelBuffer, OxiimgError> {
        let decoded = decode_avif(bytes)?;
        let format = if decoded.has_alpha {
            PixelFormat::Rgba8
        } else {
            PixelFormat::Rgb8
        };
        PixelBuffer::new(decoded.bytes, decoded.width, decoded.height, format)
    }
}
