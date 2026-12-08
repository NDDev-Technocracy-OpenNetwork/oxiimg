use thiserror::Error;

/// Errors returned by [`crate::encode_avif`], [`crate::decode_avif`], and view validation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AvifFfiError {
    /// Image width or height was zero.
    #[error("invalid image dimensions: {width}x{height} (must be non-zero)")]
    InvalidDimensions {
        /// Supplied image width in pixels.
        width: u32,
        /// Supplied image height in pixels.
        height: u32,
    },

    /// Image dimensions or total pixel count exceeded configured safety caps.
    #[error(
        "image dimensions {width}x{height} exceed limit (max dimension {max_dimension}, max pixels {max_pixels})"
    )]
    DimensionsExceedLimit {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Configured maximum width or height in pixels.
        max_dimension: u32,
        /// Configured maximum pixel count (`width * height`).
        max_pixels: u64,
    },

    /// Row stride was smaller than `width * bytes_per_pixel` or overflowed `u32`.
    #[error("invalid row stride {stride} bytes (minimum required {min_stride} bytes)")]
    InvalidStride {
        /// Supplied stride in bytes.
        stride: usize,
        /// Minimum valid stride in bytes.
        min_stride: usize,
    },

    /// Input pixel slice had fewer bytes than `stride * height`.
    #[error("pixel buffer too small: expected at least {expected} bytes, got {actual}")]
    BufferTooSmall {
        /// Minimum required buffer size in bytes.
        expected: usize,
        /// Actual supplied buffer length in bytes.
        actual: usize,
    },

    /// One of the encoder or decoder configuration parameters was out of range.
    #[error("invalid parameter `{name}`: {detail}")]
    InvalidParameter {
        /// Parameter name.
        name: &'static str,
        /// Human-readable validation reason.
        detail: String,
    },

    /// A codec-specific option key or value contained an interior NUL byte.
    #[error("codec option `{name}` contains an interior NUL byte")]
    InteriorNul {
        /// Name of the offending key or value field.
        name: String,
    },

    /// Native libavif allocation returned a null pointer.
    #[error("libavif allocation failed during {0}")]
    AllocationFailed(&'static str),

    /// A libavif FFI operation returned a non-OK result code.
    #[error("libavif {operation} failed (code {code}): {message}")]
    LibAvif {
        /// Native operation name.
        operation: &'static str,
        /// Numeric `avifResult` error code.
        code: u32,
        /// Diagnostic error text from libavif.
        message: String,
    },

    /// Empty byte slice was supplied to the decoder.
    #[error("cannot decode empty AVIF input")]
    EmptyInput,

    /// Native codec operations are stubbed when compiling under `cfg(docsrs)`.
    #[error("native AVIF FFI execution is disabled under cfg(docsrs)")]
    UnsupportedOnDocsRs,
}
