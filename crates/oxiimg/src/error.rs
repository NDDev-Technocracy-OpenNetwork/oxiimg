use thiserror::Error;

/// Errors returned by `oxiimg` library operations.
#[derive(Debug, Error)]
pub enum OxiimgError {
    /// Image width or height was zero.
    #[error("invalid image dimensions: {width}x{height} (must be non-zero)")]
    InvalidDimensions {
        /// Supplied width in pixels.
        width: u32,
        /// Supplied height in pixels.
        height: u32,
    },

    /// Row stride was smaller than `width * bytes_per_pixel`.
    #[error("invalid row stride {stride} bytes (minimum required {min_stride} bytes)")]
    InvalidStride {
        /// Supplied stride in bytes.
        stride: usize,
        /// Minimum required stride in bytes.
        min_stride: usize,
    },

    /// Supplied pixel buffer was shorter than required for dimensions and stride.
    #[error("pixel buffer too small: expected at least {expected} bytes, got {actual}")]
    BufferTooSmall {
        /// Minimum required length in bytes.
        expected: usize,
        /// Actual length in bytes.
        actual: usize,
    },

    /// One of the caller options was out of bounds or inconsistent.
    #[error("invalid parameter `{name}`: {detail}")]
    InvalidParameter {
        /// Parameter name.
        name: &'static str,
        /// Human-readable validation detail.
        detail: String,
    },

    /// Native AVIF encoder or decoder error.
    #[error("AVIF codec error: {0}")]
    Avif(#[from] oxiimg_avif_ffi::AvifFfiError),

    /// WebP encoding or decoding error.
    #[error("WebP codec error: {0}")]
    Webp(String),

    /// WebP container metadata muxing or parsing error.
    #[error("WebP metadata container error: {0}")]
    WebpMux(String),

    /// General image decoding error.
    #[error("image decode error: {0}")]
    ImageDecode(String),

    /// Image resizing error.
    #[error("image resize error: {0}")]
    Resize(String),

    /// Perceptual quality scoring error.
    #[error("perceptual metric error: {0}")]
    Metric(String),

    /// PDF parsing or rendering error.
    #[error("PDF processing error: {0}")]
    Pdf(String),

    /// Resource limit exceeded (page count or pixel count safety cap).
    #[error("resource limit exceeded: {0}")]
    ResourceLimit(String),

    /// I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
