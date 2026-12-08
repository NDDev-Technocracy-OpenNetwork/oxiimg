//! Swappable AVIF and WebP codec traits, default backends, WebP metadata muxing, and image decoding.

mod avif;
mod decode;
mod webp;
pub mod webp_mux;

pub use crate::codecs::avif::{AvifBackend, AvifParams};
pub use crate::codecs::decode::{decode_image, decode_to_rgb8, decode_to_rgba8};
pub use crate::codecs::webp::{
    WebpBackend, WebpLosslessParams, WebpLossyParams, quantize_luma_palette,
};
pub use crate::codecs::webp_mux::{
    WebpMetadata, extract_webp_metadata, inspect_webp_canvas, mux_webp_metadata,
};

use crate::error::OxiimgError;
use crate::pixels::{ImageView, PixelBuffer};

/// Swappable AVIF encoding and decoding backend contract.
pub trait AvifCodec: Send + Sync {
    /// Encodes `view` into an AVIF bitstream.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] on validation or codec failure.
    fn encode(&self, view: ImageView<'_>, params: &AvifParams) -> Result<Vec<u8>, OxiimgError>;

    /// Decodes an AVIF bitstream into a [`PixelBuffer`].
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if the stream is invalid or exceeds safety limits.
    fn decode(&self, bytes: &[u8]) -> Result<PixelBuffer, OxiimgError>;
}

/// Swappable WebP encoding and decoding backend contract.
pub trait WebpCodec: Send + Sync {
    /// Encodes `view` using lossy WebP (`sharp_yuv`, never palette-quantized).
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] on validation or codec failure.
    fn encode_lossy(
        &self,
        view: ImageView<'_>,
        params: &WebpLossyParams,
    ) -> Result<Vec<u8>, OxiimgError>;

    /// Encodes `view` using lossless WebP (`VP8L`).
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] on validation or codec failure.
    fn encode_lossless(
        &self,
        view: ImageView<'_>,
        params: &WebpLosslessParams,
    ) -> Result<Vec<u8>, OxiimgError>;

    /// Decodes a WebP bitstream into a [`PixelBuffer`].
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError`] if the stream is invalid.
    fn decode(&self, bytes: &[u8]) -> Result<PixelBuffer, OxiimgError>;
}
