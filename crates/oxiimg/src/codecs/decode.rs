use crate::codecs::webp_mux::is_webp_header;
use crate::codecs::{AvifBackend, AvifCodec, WebpBackend, WebpCodec};
use crate::error::OxiimgError;
use crate::pixels::PixelBuffer;

/// Decodes PNG, JPEG, WebP, AVIF, GIF, BMP, or TIFF bytes into an owned [`PixelBuffer`].
///
/// Preserves alpha (`Rgba8`), RGB (`Rgb8`), or grayscale (`Gray8`) as reported by the decoder.
///
/// # Errors
///
/// Returns [`OxiimgError`] if `bytes` is empty, corrupt, or in an unsupported format.
pub fn decode_image(bytes: &[u8]) -> Result<PixelBuffer, OxiimgError> {
    if bytes.is_empty() {
        return Err(OxiimgError::ImageDecode("input bytes are empty".to_owned()));
    }
    if oxiimg_avif_ffi::is_avif_header(bytes) {
        return AvifBackend.decode(bytes);
    }
    if is_webp_header(bytes) {
        return WebpBackend.decode(bytes);
    }
    let dyn_img =
        image::load_from_memory(bytes).map_err(|err| OxiimgError::ImageDecode(err.to_string()))?;
    PixelBuffer::from_dynamic_image(dyn_img)
}

/// Decodes any supported image format into a tightly packed [`crate::PixelFormat::Rgb8`] buffer.
///
/// # Errors
///
/// Returns [`OxiimgError`] if decoding fails.
pub fn decode_to_rgb8(bytes: &[u8]) -> Result<PixelBuffer, OxiimgError> {
    Ok(decode_image(bytes)?.to_rgb8())
}

/// Decodes any supported image format into a tightly packed [`crate::PixelFormat::Rgba8`] buffer.
///
/// # Errors
///
/// Returns [`OxiimgError`] if decoding fails.
pub fn decode_to_rgba8(bytes: &[u8]) -> Result<PixelBuffer, OxiimgError> {
    Ok(decode_image(bytes)?.to_rgba8())
}
