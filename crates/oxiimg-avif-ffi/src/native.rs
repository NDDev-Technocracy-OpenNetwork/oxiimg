#[cfg(not(docsrs))]
mod imp {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int};
    use std::ptr::{self, NonNull};
    use std::slice;

    use libavif_sys as sys;

    use crate::error::AvifFfiError;
    use crate::types::{
        AvifEncodeConfig, Cicp, ColorRange, DecodeLimits, DecodedAvif, ImageMetadata,
        MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS, PixelLayout, RawImageView, YuvFormat,
    };

    // Note: Native C allocator OOM (`avif*Create` returning NULL) is checked by every guard
    // constructor and mapped to `AvifFfiError::AllocationFailed`, though deterministic OOM
    // injection is not feasible without replacing the global C allocator.
    struct AvifImageGuard(NonNull<sys::avifImage>);

    impl AvifImageGuard {
        fn new(
            width: u32,
            height: u32,
            depth: u32,
            yuv_format: sys::avifPixelFormat,
        ) -> Result<Self, AvifFfiError> {
            // SAFETY: `avifImageCreate` is safe to call with valid integer dimensions,
            // depth (`8` or `10`), and a valid `avifPixelFormat` enum constant.
            // Null return is checked immediately below.
            let raw = unsafe { sys::avifImageCreate(width, height, depth, yuv_format) };
            NonNull::new(raw)
                .map(Self)
                .ok_or(AvifFfiError::AllocationFailed("avifImageCreate"))
        }

        fn as_ptr(&self) -> *const sys::avifImage {
            self.0.as_ptr()
        }

        fn as_mut_ptr(&mut self) -> *mut sys::avifImage {
            self.0.as_ptr()
        }

        fn as_mut(&mut self) -> &mut sys::avifImage {
            // SAFETY: `self.0` is a valid, uniquely owned `avifImage` created by `avifImageCreate`.
            unsafe { self.0.as_mut() }
        }
    }

    impl Drop for AvifImageGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was allocated by `avifImageCreate` and is destroyed exactly once.
            unsafe { sys::avifImageDestroy(self.0.as_ptr()) };
        }
    }

    struct AvifEncoderGuard(NonNull<sys::avifEncoder>);

    impl AvifEncoderGuard {
        fn new() -> Result<Self, AvifFfiError> {
            // SAFETY: `avifEncoderCreate` takes no arguments and returns either a valid
            // heap-allocated `avifEncoder` or null on allocation failure.
            let raw = unsafe { sys::avifEncoderCreate() };
            NonNull::new(raw)
                .map(Self)
                .ok_or(AvifFfiError::AllocationFailed("avifEncoderCreate"))
        }

        fn as_mut_ptr(&mut self) -> *mut sys::avifEncoder {
            self.0.as_ptr()
        }

        fn as_mut(&mut self) -> &mut sys::avifEncoder {
            // SAFETY: `self.0` is a valid, uniquely owned `avifEncoder`.
            unsafe { self.0.as_mut() }
        }

        fn diag_message(&self) -> Option<String> {
            // SAFETY: `self.0` is valid and `diag.error` is a NUL-terminated fixed C char array.
            let diag = unsafe { &(*self.0.as_ptr()).diag.error };
            c_char_array_to_string(diag)
        }
    }

    impl Drop for AvifEncoderGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was allocated by `avifEncoderCreate` and is destroyed exactly once.
            unsafe { sys::avifEncoderDestroy(self.0.as_ptr()) };
        }
    }

    struct AvifDecoderGuard(NonNull<sys::avifDecoder>);

    impl AvifDecoderGuard {
        fn new() -> Result<Self, AvifFfiError> {
            // SAFETY: `avifDecoderCreate` takes no arguments and returns either a valid
            // heap-allocated `avifDecoder` or null on allocation failure.
            let raw = unsafe { sys::avifDecoderCreate() };
            NonNull::new(raw)
                .map(Self)
                .ok_or(AvifFfiError::AllocationFailed("avifDecoderCreate"))
        }

        fn as_mut_ptr(&mut self) -> *mut sys::avifDecoder {
            self.0.as_ptr()
        }

        fn as_ref(&self) -> &sys::avifDecoder {
            // SAFETY: `self.0` is a valid `avifDecoder` owned by this guard.
            unsafe { self.0.as_ref() }
        }

        fn as_mut(&mut self) -> &mut sys::avifDecoder {
            // SAFETY: `self.0` is a valid, uniquely owned `avifDecoder`.
            unsafe { self.0.as_mut() }
        }

        fn diag_message(&self) -> Option<String> {
            // SAFETY: `self.0` is valid and `diag.error` is a NUL-terminated fixed C char array.
            let diag = unsafe { &(*self.0.as_ptr()).diag.error };
            c_char_array_to_string(diag)
        }
    }

    impl Drop for AvifDecoderGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was allocated by `avifDecoderCreate` and is destroyed exactly once.
            unsafe { sys::avifDecoderDestroy(self.0.as_ptr()) };
        }
    }

    struct AvifRwDataGuard(sys::avifRWData);

    impl AvifRwDataGuard {
        fn empty() -> Self {
            Self(sys::avifRWData {
                data: ptr::null_mut(),
                size: 0,
            })
        }

        fn as_mut_ptr(&mut self) -> *mut sys::avifRWData {
            &mut self.0
        }

        fn as_slice(&self) -> &[u8] {
            if self.0.data.is_null() || self.0.size == 0 {
                &[]
            } else {
                // SAFETY: When `data` is non-null and `size > 0`, libavif owns a valid
                // contiguous allocation of `size` bytes until `avifRWDataFree` runs in `Drop`.
                unsafe { slice::from_raw_parts(self.0.data, self.0.size) }
            }
        }
    }

    impl Drop for AvifRwDataGuard {
        fn drop(&mut self) {
            // SAFETY: `avifRWDataFree` safely frees or no-ops on an initialized `avifRWData`.
            unsafe { sys::avifRWDataFree(&mut self.0) };
        }
    }

    fn c_char_array_to_string(buf: &[c_char]) -> Option<String> {
        let nul_pos = buf.iter().position(|&c| c == 0)?;
        if nul_pos == 0 {
            return None;
        }
        // SAFETY: `buf[..=nul_pos]` is valid memory terminated by NUL at `nul_pos`.
        let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
        Some(cstr.to_string_lossy().into_owned())
    }

    fn result_string(code: sys::avifResult) -> String {
        // SAFETY: `avifResultToString` always returns a static NUL-terminated C string.
        let ptr = unsafe { sys::avifResultToString(code) };
        if ptr.is_null() {
            format!("code {code}")
        } else {
            // SAFETY: `ptr` is non-null and points to a static NUL-terminated C string in libavif.
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    fn check_avif_result(
        operation: &'static str,
        code: sys::avifResult,
        diag: Option<String>,
    ) -> Result<(), AvifFfiError> {
        if code == sys::AVIF_RESULT_OK {
            return Ok(());
        }
        let base = result_string(code);
        let message = match diag {
            Some(detail) => format!("{base}: {detail}"),
            None => base,
        };
        Err(AvifFfiError::LibAvif {
            operation,
            code,
            message,
        })
    }

    fn effective_threads(requested: usize) -> c_int {
        let count = if requested == 0 {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get())
                .min(8)
        } else {
            requested.min(64)
        };
        c_int::try_from(count).unwrap_or(1).max(1)
    }

    fn yuv_to_sys(format: YuvFormat) -> sys::avifPixelFormat {
        match format {
            YuvFormat::Yuv400 => sys::AVIF_PIXEL_FORMAT_YUV400,
            YuvFormat::Yuv420 => sys::AVIF_PIXEL_FORMAT_YUV420,
            YuvFormat::Yuv422 => sys::AVIF_PIXEL_FORMAT_YUV422,
            YuvFormat::Yuv444 => sys::AVIF_PIXEL_FORMAT_YUV444,
        }
    }

    fn yuv_from_sys(format: sys::avifPixelFormat) -> YuvFormat {
        match format {
            sys::AVIF_PIXEL_FORMAT_YUV400 => YuvFormat::Yuv400,
            sys::AVIF_PIXEL_FORMAT_YUV422 => YuvFormat::Yuv422,
            sys::AVIF_PIXEL_FORMAT_YUV444 => YuvFormat::Yuv444,
            _ => YuvFormat::Yuv420,
        }
    }

    fn set_codec_option(
        encoder: &mut AvifEncoderGuard,
        key: &str,
        value: &str,
    ) -> Result<(), AvifFfiError> {
        let c_key = CString::new(key).map_err(|_| AvifFfiError::InteriorNul {
            name: "codec_options.key".to_owned(),
        })?;
        let c_val = CString::new(value).map_err(|_| AvifFfiError::InteriorNul {
            name: format!("codec_options[{key}]"),
        })?;
        // SAFETY: `encoder` is a valid `avifEncoder` and both `c_key` and `c_val` are
        // valid NUL-terminated C strings; libavif copies both strings internally.
        let res = unsafe {
            sys::avifEncoderSetCodecSpecificOption(
                encoder.as_mut_ptr(),
                c_key.as_ptr(),
                c_val.as_ptr(),
            )
        };
        check_avif_result(
            "avifEncoderSetCodecSpecificOption",
            res,
            encoder.diag_message(),
        )
    }

    fn rw_data_to_option(raw: &sys::avifRWData) -> Option<Vec<u8>> {
        if raw.data.is_null() || raw.size == 0 {
            None
        } else {
            // SAFETY: `raw.data` is non-null and points to `raw.size` readable bytes owned by
            // the parent `avifImage` for the duration of this borrow.
            let bytes = unsafe { slice::from_raw_parts(raw.data, raw.size) };
            Some(bytes.to_vec())
        }
    }

    pub(crate) fn encode_avif(
        view: RawImageView<'_>,
        config: &AvifEncodeConfig,
    ) -> Result<Vec<u8>, AvifFfiError> {
        config.validate()?;

        let mut image = AvifImageGuard::new(
            view.width(),
            view.height(),
            config.bit_depth.bits(),
            yuv_to_sys(config.chroma),
        )?;

        let cicp = config.metadata.cicp.unwrap_or_else(Cicp::srgb);
        {
            let img = image.as_mut();
            img.colorPrimaries = cicp.color_primaries;
            img.transferCharacteristics = cicp.transfer_characteristics;
            img.matrixCoefficients = cicp.matrix_coefficients;
            img.yuvRange = match cicp.range {
                ColorRange::Limited => sys::AVIF_RANGE_LIMITED,
                ColorRange::Full => sys::AVIF_RANGE_FULL,
            };
        }

        if let Some(icc) = config.metadata.icc.as_deref()
            && !icc.is_empty()
        {
            // SAFETY: `image` is a valid `avifImage` and `icc` is a valid byte slice of `icc.len()`.
            let res =
                unsafe { sys::avifImageSetProfileICC(image.as_mut_ptr(), icc.as_ptr(), icc.len()) };
            check_avif_result("avifImageSetProfileICC", res, None)?;
        }

        if let Some(exif) = config.metadata.exif.as_deref()
            && !exif.is_empty()
        {
            // SAFETY: `image` is a valid `avifImage` and `exif` is a valid byte slice of `exif.len()`.
            let res = unsafe {
                sys::avifImageSetMetadataExif(image.as_mut_ptr(), exif.as_ptr(), exif.len())
            };
            check_avif_result("avifImageSetMetadataExif", res, None)?;
        }

        if let Some(xmp) = config.metadata.xmp.as_deref()
            && !xmp.is_empty()
        {
            // SAFETY: `image` is a valid `avifImage` and `xmp` is a valid byte slice of `xmp.len()`.
            let res = unsafe {
                sys::avifImageSetMetadataXMP(image.as_mut_ptr(), xmp.as_ptr(), xmp.len())
            };
            check_avif_result("avifImageSetMetadataXMP", res, None)?;
        }

        let threads = effective_threads(config.threads);
        let mut rgb = sys::avifRGBImage::default();
        // SAFETY: `rgb` is a valid mutable `avifRGBImage` and `image` is a valid `avifImage`.
        unsafe { sys::avifRGBImageSetDefaults(&mut rgb, image.as_ptr()) };

        rgb.depth = 8;
        rgb.format = match view.layout() {
            PixelLayout::Gray8 => sys::AVIF_RGB_FORMAT_GRAY,
            PixelLayout::Rgb8 => sys::AVIF_RGB_FORMAT_RGB,
            PixelLayout::Rgba8 => sys::AVIF_RGB_FORMAT_RGBA,
        };
        rgb.ignoreAlpha = if matches!(view.layout(), PixelLayout::Rgba8) {
            sys::AVIF_FALSE as c_int
        } else {
            sys::AVIF_TRUE as c_int
        };
        rgb.maxThreads = threads;
        rgb.rowBytes = u32::try_from(view.stride()).map_err(|_| AvifFfiError::InvalidStride {
            stride: view.stride(),
            min_stride: (view.width() as usize) * view.layout().bytes_per_pixel(),
        })?;
        // libavif declares `rgb.pixels` as `*mut u8` because `avifRGBImage` is shared between
        // RGB->YUV and YUV->RGB, but `avifImageRGBToYUV` strictly reads from `rgb.pixels`.
        rgb.pixels = view.bytes().as_ptr().cast_mut();

        // SAFETY: `image` is valid, `rgb` has validated dimensions, stride (`rowBytes`), and
        // `view.bytes()` has at least `(height - 1) * stride + width * bpp` readable bytes.
        // `avifImageRGBToYUV` only reads `rgb.pixels` and writes into `image`'s allocated YUV planes.
        let reformat_res = unsafe { sys::avifImageRGBToYUV(image.as_mut_ptr(), &rgb) };
        check_avif_result("avifImageRGBToYUV", reformat_res, None)?;

        let mut encoder = AvifEncoderGuard::new()?;
        {
            let enc = encoder.as_mut();
            enc.codecChoice = sys::AVIF_CODEC_CHOICE_AOM;
            enc.maxThreads = threads;
            enc.speed = c_int::from(config.speed);
            enc.quality = c_int::from(config.quality);
            enc.qualityAlpha = c_int::from(config.quality_alpha);
            enc.autoTiling = if config.auto_tiling {
                sys::AVIF_TRUE as c_int
            } else {
                sys::AVIF_FALSE as c_int
            };
            enc.tileRowsLog2 = c_int::from(config.tile_rows_log2);
            enc.tileColsLog2 = c_int::from(config.tile_cols_log2);
        }

        if let Some(tune) = config.tune {
            set_codec_option(&mut encoder, "tune", tune.as_aom_str())?;
        }
        if let Some(sharpness) = config.sharpness {
            set_codec_option(&mut encoder, "sharpness", &sharpness.to_string())?;
        }
        if let Some(enable_qm) = config.enable_qm {
            set_codec_option(&mut encoder, "enable-qm", if enable_qm { "1" } else { "0" })?;
        }
        for (key, value) in &config.codec_options {
            set_codec_option(&mut encoder, key, value)?;
        }

        let mut output = AvifRwDataGuard::empty();
        // SAFETY: `encoder`, `image`, and `output` are valid initialized libavif structures.
        // `avifEncoderWrite` writes the encoded AVIF stream into `output`, which `AvifRwDataGuard` frees.
        let write_res = unsafe {
            sys::avifEncoderWrite(encoder.as_mut_ptr(), image.as_ptr(), output.as_mut_ptr())
        };
        check_avif_result("avifEncoderWrite", write_res, encoder.diag_message())?;

        Ok(output.as_slice().to_vec())
    }

    pub(crate) fn decode_avif_with_limits(
        bytes: &[u8],
        limits: DecodeLimits,
    ) -> Result<DecodedAvif, AvifFfiError> {
        if bytes.is_empty() {
            return Err(AvifFfiError::EmptyInput);
        }
        if limits.max_dimension == 0 || limits.max_pixels == 0 {
            return Err(AvifFfiError::InvalidParameter {
                name: "limits",
                detail: "decode limits must be non-zero".to_owned(),
            });
        }

        let mut decoder = AvifDecoderGuard::new()?;
        {
            // Keep libavif's header parser bounded by our hard global caps while enforcing
            // caller-supplied `limits` deterministically right after header parse (before
            // `avifDecoderNextImage` allocates pixel planes).
            let hard_dim = limits.max_dimension.max(MAX_IMAGE_DIMENSION);
            let hard_pixels = limits.max_pixels.max(MAX_IMAGE_PIXELS);
            let dec = decoder.as_mut();
            dec.codecChoice = sys::AVIF_CODEC_CHOICE_AOM;
            dec.maxThreads = effective_threads(0);
            dec.imageDimensionLimit = hard_dim;
            dec.imageSizeLimit =
                u32::try_from(hard_pixels.min(u64::from(u32::MAX))).unwrap_or(u32::MAX);
            dec.imageCountLimit = 1;
        }

        // SAFETY: `decoder` is valid and `bytes` lives for the entire lifetime of `decoder`
        // inside this function (dropped before `bytes` borrow ends).
        let io_res = unsafe {
            sys::avifDecoderSetIOMemory(decoder.as_mut_ptr(), bytes.as_ptr(), bytes.len())
        };
        check_avif_result("avifDecoderSetIOMemory", io_res, decoder.diag_message())?;

        // SAFETY: `decoder` has an active memory reader over `bytes`.
        let parse_res = unsafe { sys::avifDecoderParse(decoder.as_mut_ptr()) };
        check_avif_result("avifDecoderParse", parse_res, decoder.diag_message())?;

        let parsed_img_ptr = decoder.as_ref().image;
        if parsed_img_ptr.is_null() {
            return Err(AvifFfiError::LibAvif {
                operation: "avifDecoderParse",
                code: sys::AVIF_RESULT_NO_CONTENT,
                message: "decoder image pointer was null after parse".to_owned(),
            });
        }
        // SAFETY: `avifDecoderParse` succeeded and `parsed_img_ptr` was checked non-null.
        let (parsed_w, parsed_h) = unsafe { ((*parsed_img_ptr).width, (*parsed_img_ptr).height) };
        if parsed_w == 0 || parsed_h == 0 {
            return Err(AvifFfiError::InvalidDimensions {
                width: parsed_w,
                height: parsed_h,
            });
        }
        let total_pixels = u64::from(parsed_w).saturating_mul(u64::from(parsed_h));
        if parsed_w > limits.max_dimension
            || parsed_h > limits.max_dimension
            || total_pixels > limits.max_pixels
        {
            return Err(AvifFfiError::DimensionsExceedLimit {
                width: parsed_w,
                height: parsed_h,
                max_dimension: limits.max_dimension,
                max_pixels: limits.max_pixels,
            });
        }

        // SAFETY: `decoder` was parsed and image dimensions passed our configured limits.
        let next_res = unsafe { sys::avifDecoderNextImage(decoder.as_mut_ptr()) };
        check_avif_result("avifDecoderNextImage", next_res, decoder.diag_message())?;

        let dec_ref = decoder.as_ref();
        let img_ptr = dec_ref.image;
        if img_ptr.is_null() {
            return Err(AvifFfiError::LibAvif {
                operation: "avifDecoderNextImage",
                code: sys::AVIF_RESULT_NO_CONTENT,
                message: "decoder image pointer was null after decode".to_owned(),
            });
        }
        // SAFETY: `avifDecoderNextImage` succeeded and `img_ptr` is owned by `decoder`.
        let img = unsafe { &*img_ptr };
        let width = img.width;
        let height = img.height;
        let has_alpha = !img.alphaPlane.is_null() && dec_ref.alphaPresent != 0;
        let channels = if has_alpha { 4usize } else { 3usize };
        let row_bytes =
            (width as usize)
                .checked_mul(channels)
                .ok_or(AvifFfiError::DimensionsExceedLimit {
                    width,
                    height,
                    max_dimension: limits.max_dimension,
                    max_pixels: limits.max_pixels,
                })?;
        let row_bytes_u32 =
            u32::try_from(row_bytes).map_err(|_| AvifFfiError::DimensionsExceedLimit {
                width,
                height,
                max_dimension: limits.max_dimension,
                max_pixels: limits.max_pixels,
            })?;
        let total_bytes =
            row_bytes
                .checked_mul(height as usize)
                .ok_or(AvifFfiError::DimensionsExceedLimit {
                    width,
                    height,
                    max_dimension: limits.max_dimension,
                    max_pixels: limits.max_pixels,
                })?;

        let mut pixels = vec![0u8; total_bytes];
        let mut rgb = sys::avifRGBImage::default();
        // SAFETY: `rgb` is a valid mutable `avifRGBImage` and `img_ptr` is valid.
        unsafe { sys::avifRGBImageSetDefaults(&mut rgb, img_ptr) };

        rgb.depth = 8;
        rgb.format = if has_alpha {
            sys::AVIF_RGB_FORMAT_RGBA
        } else {
            sys::AVIF_RGB_FORMAT_RGB
        };
        rgb.ignoreAlpha = if has_alpha {
            sys::AVIF_FALSE as c_int
        } else {
            sys::AVIF_TRUE as c_int
        };
        rgb.maxThreads = effective_threads(0);
        rgb.pixels = pixels.as_mut_ptr();
        rgb.rowBytes = row_bytes_u32;

        // SAFETY: `img_ptr` holds decoded YUV/alpha planes and `pixels` has exact writable
        // capacity `row_bytes * height` matching `rgb.rowBytes` and `rgb.height`.
        let to_rgb_res = unsafe { sys::avifImageYUVToRGB(img_ptr, &mut rgb) };
        check_avif_result("avifImageYUVToRGB", to_rgb_res, decoder.diag_message())?;

        let metadata = ImageMetadata {
            icc: rw_data_to_option(&img.icc),
            exif: rw_data_to_option(&img.exif),
            xmp: rw_data_to_option(&img.xmp),
            cicp: Some(Cicp {
                color_primaries: img.colorPrimaries,
                transfer_characteristics: img.transferCharacteristics,
                matrix_coefficients: img.matrixCoefficients,
                range: if img.yuvRange == sys::AVIF_RANGE_LIMITED {
                    ColorRange::Limited
                } else {
                    ColorRange::Full
                },
            }),
        };

        Ok(DecodedAvif {
            bytes: pixels,
            width,
            height,
            has_alpha,
            bit_depth: u8::try_from(img.depth).unwrap_or(8),
            yuv_format: yuv_from_sys(img.yuvFormat),
            metadata,
        })
    }

    pub(crate) fn is_avif_header(bytes: &[u8]) -> bool {
        if bytes.len() < 12 {
            return false;
        }
        let ro = sys::avifROData {
            data: bytes.as_ptr(),
            size: bytes.len(),
        };
        // SAFETY: `ro` points to the valid immutable `bytes` slice for the duration of the call.
        unsafe { sys::avifPeekCompatibleFileType(&ro) != 0 }
    }

    pub(crate) fn libavif_version() -> String {
        // SAFETY: `avifVersion` returns a static NUL-terminated C string.
        let ptr = unsafe { sys::avifVersion() };
        if ptr.is_null() {
            "unknown".to_owned()
        } else {
            // SAFETY: `ptr` is a valid static NUL-terminated string from libavif.
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

#[cfg(docsrs)]
mod imp {
    use crate::error::AvifFfiError;
    use crate::types::{AvifEncodeConfig, DecodeLimits, DecodedAvif, RawImageView};

    pub(crate) fn encode_avif(
        _view: RawImageView<'_>,
        config: &AvifEncodeConfig,
    ) -> Result<Vec<u8>, AvifFfiError> {
        config.validate()?;
        Err(AvifFfiError::UnsupportedOnDocsRs)
    }

    pub(crate) fn decode_avif_with_limits(
        bytes: &[u8],
        _limits: DecodeLimits,
    ) -> Result<DecodedAvif, AvifFfiError> {
        if bytes.is_empty() {
            return Err(AvifFfiError::EmptyInput);
        }
        Err(AvifFfiError::UnsupportedOnDocsRs)
    }

    pub(crate) fn is_avif_header(bytes: &[u8]) -> bool {
        bytes.len() >= 12 && &bytes[4..8] == b"ftyp"
    }

    pub(crate) fn libavif_version() -> String {
        "docsrs".to_owned()
    }
}

pub(crate) use imp::{decode_avif_with_limits, encode_avif, is_avif_header, libavif_version};
