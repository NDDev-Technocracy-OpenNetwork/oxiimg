use std::borrow::Cow;

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use oxiimg_avif_ffi::{AvifTune, BitDepth, ImageMetadata, YuvFormat};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::classify::{ContentClass, classify_image};
use crate::codecs::{
    AvifBackend, AvifCodec, AvifParams, WebpBackend, WebpCodec, WebpLosslessParams,
    WebpLossyParams, WebpMetadata, decode_image, quantize_luma_palette,
};
use crate::error::OxiimgError;
use crate::metric::{PerceptualScorer, PreparedReference, Ssimulacra2Scorer};
use crate::pixels::{ImageView, PixelBuffer, PixelFormat};
use crate::search::{SearchConfig, search_quality};

/// Encoded output image container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    /// AVIF (ISO BMFF + AV1).
    Avif,
    /// WebP (VP8 / VP8L / VP8X).
    Webp,
}

impl OutputFormat {
    /// Returns the conventional lowercase file extension (`"avif"` or `"webp"`).
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Avif => "avif",
            Self::Webp => "webp",
        }
    }
}

/// Format and encoding strategy selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncodeMode {
    /// Classify content automatically: `1/2/3-bit` palette lossless WebP for near-bilevel
    /// monochrome images, and `2x2` tiled AVIF (`tune=iq`) for continuous-tone grayscale and color.
    #[default]
    Auto,
    /// Force AVIF encoding (`2x2` tiled `libaom` by default).
    Avif,
    /// Force lossy WebP (`sharp_yuv`). Never palette-quantizes, preserving subtle 8-bit residuals.
    WebpLossy,
    /// Force `1/2/3-bit` palette lossless WebP (`VP8L`).
    WebpLosslessPalette,
}

/// Speed-versus-compression preset across AVIF and WebP encoders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedPreset {
    /// Highest archival compression efficiency (`AVIF speed=4`, `WebP method=4`).
    Archive,
    /// Default balanced speed and compression (`AVIF speed=6`, `WebP method=4`).
    #[default]
    Balanced,
    /// Low-latency wire re-encoding (`AVIF speed=8`, `WebP method=2`).
    FastWire,
}

impl SpeedPreset {
    /// Returns the `libavif` speed parameter (`0..=10`).
    #[must_use]
    pub const fn avif_speed(self) -> u8 {
        match self {
            Self::Archive => 4,
            Self::Balanced => 6,
            Self::FastWire => 8,
        }
    }

    /// Returns the `libwebp` effort method (`0..=6`) for lossy encoding.
    #[must_use]
    pub const fn webp_lossy_method(self) -> u8 {
        match self {
            Self::Archive | Self::Balanced => 4,
            Self::FastWire => 2,
        }
    }

    /// Returns the `libwebp` effort method (`0..=6`) for lossless encoding.
    #[must_use]
    pub const fn webp_lossless_method(self) -> u8 {
        match self {
            Self::Archive | Self::Balanced => 4,
            Self::FastWire => 2,
        }
    }
}

/// Policy for container metadata (`ICC`, `EXIF`, `XMP`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataPolicy {
    /// Strip metadata for minimum byte size (default).
    #[default]
    Strip,
    /// Preserve supplied ICC, EXIF, and XMP metadata in the encoded output.
    Preserve,
}

/// Options controlling [`optimize_pixels`] and [`optimize_bytes`].
#[derive(Debug, Clone)]
pub struct OptimizeOptions {
    /// Target format / adaptive routing mode.
    pub mode: EncodeMode,
    /// Target minimum SSIMULACRA2 score when performing perceptual quality search (default `80.5`).
    pub target_ssimulacra2: Option<f64>,
    /// Optional fixed quality (`0..=100`) bypassing perceptual quality search.
    pub fixed_quality: Option<u8>,
    /// Speed-versus-compression preset.
    pub speed_preset: SpeedPreset,
    /// AVIF tile grid `(tile_rows_log2, tile_cols_log2)` (default `Some((1, 1))` = `2x2` tiling).
    pub tile_grid: Option<(u8, u8)>,
    /// Optional AVIF YUV subsampling override (`None` selects `Yuv400` for grayscale and `Yuv420` for color).
    pub chroma: Option<YuvFormat>,
    /// AVIF sample bit depth (`8` or `10`).
    pub bit_depth: BitDepth,
    /// AVIF perceptual tuning mode (default `Some(AvifTune::Iq)`).
    pub tune: Option<AvifTune>,
    /// Metadata handling policy.
    pub metadata_policy: MetadataPolicy,
    /// Optional metadata attached when [`MetadataPolicy::Preserve`] is selected.
    pub metadata: ImageMetadata,
    /// Maximum perceptual quality search probes (default `4`).
    pub max_probes: usize,
    /// Worker thread count for AVIF encoding (`0` for automatic).
    pub threads: usize,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        Self {
            mode: EncodeMode::Auto,
            target_ssimulacra2: Some(80.5),
            fixed_quality: None,
            speed_preset: SpeedPreset::Balanced,
            tile_grid: Some((1, 1)),
            chroma: None,
            bit_depth: BitDepth::Bits8,
            tune: Some(AvifTune::Iq),
            metadata_policy: MetadataPolicy::Strip,
            metadata: ImageMetadata::default(),
            max_probes: 4,
            threads: 0,
        }
    }
}

impl OptimizeOptions {
    fn effective_avif_metadata(&self) -> ImageMetadata {
        match self.metadata_policy {
            MetadataPolicy::Strip => ImageMetadata::default(),
            MetadataPolicy::Preserve => self.metadata.clone(),
        }
    }

    fn effective_webp_metadata(&self) -> WebpMetadata {
        match self.metadata_policy {
            MetadataPolicy::Strip => WebpMetadata::default(),
            MetadataPolicy::Preserve => WebpMetadata {
                icc: self.metadata.icc.clone(),
                exif: self.metadata.exif.clone(),
                xmp: self.metadata.xmp.clone(),
            },
        }
    }
}

/// Output of [`optimize_pixels`] and [`optimize_bytes`].
#[derive(Debug, Clone)]
pub struct OptimizeResult {
    /// Encoded AVIF or WebP bytes.
    pub bytes: Vec<u8>,
    /// Chosen output format.
    pub format: OutputFormat,
    /// Detected content class of the input image.
    pub content_class: ContentClass,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Chosen lossy quality parameter (`None` for lossless palette output).
    pub quality: Option<u8>,
    /// Chosen palette bit depth (`1`, `2`, or `3`) when lossless palette WebP was selected.
    pub palette_bits: Option<u8>,
    /// Measured SSIMULACRA2 score when scoring was performed.
    pub ssimulacra2: Option<f64>,
    /// True when the measured SSIMULACRA2 score met `target_ssimulacra2`, or when no target was
    /// requested (`target_ssimulacra2 == None`). Returns `false` when a target was requested on an
    /// input smaller than `8x8` pixels where SSIMULACRA2 cannot be computed.
    pub met_target: bool,
    /// Number of encoder probes executed.
    pub probes_used: usize,
}

/// Options for [`encode_dual`] (simultaneous AVIF + WebP output from one lossless pixel buffer).
#[derive(Debug, Clone)]
pub struct DualEncodeOptions {
    /// Options for the AVIF output (`mode` is forced to [`EncodeMode::Avif`]).
    pub avif: OptimizeOptions,
    /// Options for the WebP output (`mode` defaults to [`EncodeMode::WebpLossy`]; callers may set
    /// [`EncodeMode::WebpLosslessPalette`] or [`EncodeMode::Auto`] if desired).
    pub webp: OptimizeOptions,
}

impl Default for DualEncodeOptions {
    fn default() -> Self {
        Self {
            avif: OptimizeOptions {
                mode: EncodeMode::Avif,
                ..Default::default()
            },
            webp: OptimizeOptions {
                mode: EncodeMode::WebpLossy,
                ..Default::default()
            },
        }
    }
}

/// Paired AVIF and WebP results emitted by [`encode_dual`].
#[derive(Debug, Clone)]
pub struct DualEncodeResult {
    /// Encoded AVIF artifact.
    pub avif: OptimizeResult,
    /// Encoded WebP artifact.
    pub webp: OptimizeResult,
}

/// Options for fast-paint WebP preview generation via [`generate_preview`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewOptions {
    /// Maximum preview width in pixels (default `480`). Never upscales smaller inputs.
    pub max_width: u32,
    /// Optional maximum preview height in pixels.
    pub max_height: Option<u32>,
    /// Lossy WebP quality (`0..=100`, default `25`).
    pub quality: u8,
    /// WebP effort method (`0..=6`, default `2`).
    pub method: u8,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            max_width: 480,
            max_height: None,
            quality: 25,
            method: 2,
        }
    }
}

/// Output of [`generate_preview`].
#[derive(Debug, Clone)]
pub struct PreviewResult {
    /// Encoded WebP preview bytes.
    pub bytes: Vec<u8>,
    /// Preview width in pixels.
    pub width: u32,
    /// Preview height in pixels.
    pub height: u32,
}

/// Optimizes a borrowed pixel view using the default AVIF, WebP, and SSIMULACRA2 backends.
///
/// # Errors
///
/// Returns [`OxiimgError`] if parameters are invalid or encoding/scoring fails.
pub fn optimize_pixels(
    view: ImageView<'_>,
    opts: &OptimizeOptions,
) -> Result<OptimizeResult, OxiimgError> {
    optimize_pixels_with_backends(view, opts, &AvifBackend, &WebpBackend, &Ssimulacra2Scorer)
}

/// Optimizes a borrowed pixel view with explicit swappable codec and scorer trait objects.
///
/// # Errors
///
/// Returns [`OxiimgError`] if parameters are invalid or encoding/scoring fails.
pub fn optimize_pixels_with_backends(
    view: ImageView<'_>,
    opts: &OptimizeOptions,
    avif: &dyn AvifCodec,
    webp: &dyn WebpCodec,
    scorer: &dyn PerceptualScorer,
) -> Result<OptimizeResult, OxiimgError> {
    optimize_pixels_internal(view, opts, avif, webp, scorer, None)
}

fn optimize_pixels_internal(
    view: ImageView<'_>,
    opts: &OptimizeOptions,
    avif: &dyn AvifCodec,
    webp: &dyn WebpCodec,
    scorer: &dyn PerceptualScorer,
    prepared: Option<&dyn PreparedReference>,
) -> Result<OptimizeResult, OxiimgError> {
    let stats = classify_image(view);
    debug!(
        width = view.width(),
        height = view.height(),
        class = ?stats.class,
        near_bw_ratio = stats.near_bw_ratio,
        mode = ?opts.mode,
        "optimizing image"
    );

    match opts.mode {
        EncodeMode::Auto => {
            if stats.class == ContentClass::NearBilevel && !stats.has_alpha {
                let owned_prepared =
                    if prepared.is_none() && opts.target_ssimulacra2.is_some() && can_score(view) {
                        Some(scorer.prepare_reference(view)?)
                    } else {
                        None
                    };
                let active_prepared = prepared.or(owned_prepared.as_deref());
                let palette_res =
                    encode_palette_ladder(view, stats.class, opts, webp, scorer, active_prepared)?;
                if palette_res.met_target || opts.target_ssimulacra2.is_none() || !can_score(view) {
                    return Ok(palette_res);
                }
                let avif_res = encode_avif_lane(
                    view,
                    stats.class,
                    stats.has_alpha,
                    opts,
                    avif,
                    scorer,
                    active_prepared,
                )?;
                if avif_res.met_target {
                    return Ok(avif_res);
                }
                let pal_score = palette_res.ssimulacra2.unwrap_or(0.0);
                let avif_score = avif_res.ssimulacra2.unwrap_or(0.0);
                if avif_score > pal_score {
                    Ok(avif_res)
                } else {
                    Ok(palette_res)
                }
            } else {
                encode_avif_lane(
                    view,
                    stats.class,
                    stats.has_alpha,
                    opts,
                    avif,
                    scorer,
                    prepared,
                )
            }
        }
        EncodeMode::Avif => encode_avif_lane(
            view,
            stats.class,
            stats.has_alpha,
            opts,
            avif,
            scorer,
            prepared,
        ),
        EncodeMode::WebpLossy => {
            encode_webp_lossy_lane(view, stats.class, opts, webp, scorer, prepared)
        }
        EncodeMode::WebpLosslessPalette => {
            encode_palette_ladder(view, stats.class, opts, webp, scorer, prepared)
        }
    }
}

/// Decodes encoded image bytes (PNG, JPEG, WebP, AVIF, GIF, BMP, TIFF) and optimizes them.
///
/// # Errors
///
/// Returns [`OxiimgError`] if decoding or optimization fails.
pub fn optimize_bytes(input: &[u8], opts: &OptimizeOptions) -> Result<OptimizeResult, OxiimgError> {
    let buf = decode_image(input)?;
    optimize_pixels(buf.as_view(), opts)
}

/// Encodes both AVIF (`2x2` tiled) and WebP concurrently from ONE lossless pixel view, avoiding
/// any lossy-to-lossy generation loss.
///
/// # Errors
///
/// Returns [`OxiimgError`] if either AVIF or WebP encoding fails.
pub fn encode_dual(
    view: ImageView<'_>,
    opts: &DualEncodeOptions,
) -> Result<DualEncodeResult, OxiimgError> {
    let mut avif_opts = opts.avif.clone();
    avif_opts.mode = EncodeMode::Avif;

    let mut webp_opts = opts.webp.clone();
    if matches!(webp_opts.mode, EncodeMode::Avif) {
        webp_opts.mode = EncodeMode::WebpLossy;
    }

    let need_scoring = can_score(view)
        && (avif_opts.target_ssimulacra2.is_some() || webp_opts.target_ssimulacra2.is_some());
    let prepared = if need_scoring {
        Some(Ssimulacra2Scorer.prepare_reference(view)?)
    } else {
        None
    };
    let prepared_ref = prepared.as_deref();

    let (avif_res, webp_res) = rayon::join(
        || {
            optimize_pixels_internal(
                view,
                &avif_opts,
                &AvifBackend,
                &WebpBackend,
                &Ssimulacra2Scorer,
                prepared_ref,
            )
        },
        || {
            optimize_pixels_internal(
                view,
                &webp_opts,
                &AvifBackend,
                &WebpBackend,
                &Ssimulacra2Scorer,
                prepared_ref,
            )
        },
    );
    Ok(DualEncodeResult {
        avif: avif_res?,
        webp: webp_res?,
    })
}

/// Generates a proportionally resized fast-paint WebP preview (default `<= 480px` wide).
///
/// # Errors
///
/// Returns [`OxiimgError`] if resize options are invalid or WebP encoding fails.
pub fn generate_preview(
    view: ImageView<'_>,
    opts: &PreviewOptions,
) -> Result<PreviewResult, OxiimgError> {
    if opts.max_width == 0 {
        return Err(OxiimgError::InvalidParameter {
            name: "max_width",
            detail: "preview max_width must be non-zero".to_owned(),
        });
    }
    if opts.max_height == Some(0) {
        return Err(OxiimgError::InvalidParameter {
            name: "max_height",
            detail: "preview max_height must be non-zero".to_owned(),
        });
    }

    let (dst_w, dst_h) =
        fit_dimensions(view.width(), view.height(), opts.max_width, opts.max_height);
    let resized_buf = if dst_w == view.width() && dst_h == view.height() {
        None
    } else {
        Some(resize_view(view, dst_w, dst_h)?)
    };
    let preview_view = match &resized_buf {
        Some(buf) => buf.as_view(),
        None => view,
    };

    let webp_params = WebpLossyParams {
        quality: f32::from(opts.quality),
        alpha_quality: opts.quality.max(50),
        method: opts.method,
        sharp_yuv: true,
        metadata: WebpMetadata::default(),
    };
    let bytes = WebpBackend.encode_lossy(preview_view, &webp_params)?;
    Ok(PreviewResult {
        bytes,
        width: dst_w,
        height: dst_h,
    })
}

fn fit_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: Option<u32>) -> (u32, u32) {
    let scale_w = if src_w > max_w {
        f64::from(max_w) / f64::from(src_w)
    } else {
        1.0
    };
    let scale_h = match max_h {
        Some(mh) if src_h > mh => f64::from(mh) / f64::from(src_h),
        _ => 1.0,
    };
    let scale = scale_w.min(scale_h);
    if scale >= 1.0 {
        return (src_w, src_h);
    }
    let w = (f64::from(src_w) * scale).round().max(1.0) as u32;
    let h = (f64::from(src_h) * scale).round().max(1.0) as u32;
    (w.min(max_w), max_h.map_or(h, |mh| h.min(mh)))
}

fn resize_view(view: ImageView<'_>, dst_w: u32, dst_h: u32) -> Result<PixelBuffer, OxiimgError> {
    let pixel_type = match view.format() {
        PixelFormat::Gray8 => PixelType::U8,
        PixelFormat::Rgb8 => PixelType::U8x3,
        PixelFormat::Rgba8 => PixelType::U8x4,
    };
    let packed: Cow<'_, [u8]> = view.to_packed_bytes();
    let src_img = ImageRef::new(view.width(), view.height(), &packed, pixel_type)
        .map_err(|err| OxiimgError::Resize(err.to_string()))?;
    let mut dst_img = Image::new(dst_w, dst_h, pixel_type);
    let mut resizer = Resizer::new();
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
    resizer
        .resize(&src_img, &mut dst_img, Some(&options))
        .map_err(|err| OxiimgError::Resize(err.to_string()))?;
    PixelBuffer::new(dst_img.into_vec(), dst_w, dst_h, view.format())
}

fn can_score(view: ImageView<'_>) -> bool {
    view.width() >= 8 && view.height() >= 8
}

fn encode_palette_ladder(
    view: ImageView<'_>,
    content_class: ContentClass,
    opts: &OptimizeOptions,
    webp: &dyn WebpCodec,
    scorer: &dyn PerceptualScorer,
    prepared: Option<&dyn PreparedReference>,
) -> Result<OptimizeResult, OxiimgError> {
    let lossless_params = WebpLosslessParams {
        effort_quality: 75.0,
        method: opts.speed_preset.webp_lossless_method(),
        exact: false,
        metadata: opts.effective_webp_metadata(),
    };
    let target = opts.target_ssimulacra2;
    let scorable = can_score(view);

    if target.is_none() || !scorable {
        let quantized = quantize_luma_palette(view, 1)?;
        let encoded = webp.encode_lossless(quantized.as_view(), &lossless_params)?;
        return Ok(OptimizeResult {
            bytes: encoded,
            format: OutputFormat::Webp,
            content_class,
            width: view.width(),
            height: view.height(),
            quality: None,
            palette_bits: Some(1),
            ssimulacra2: None,
            met_target: target.is_none(),
            probes_used: 1,
        });
    }

    let owned_prepared = if prepared.is_none() {
        Some(scorer.prepare_reference(view)?)
    } else {
        None
    };
    let prepared_ref = prepared
        .or(owned_prepared.as_deref())
        .ok_or_else(|| OxiimgError::Metric("missing prepared reference".to_owned()))?;
    let mut best: Option<OptimizeResult> = None;

    for (idx, bits) in [1u8, 2u8, 3u8].into_iter().enumerate() {
        let probes_used = idx + 1;
        let quantized = quantize_luma_palette(view, bits)?;
        let encoded = webp.encode_lossless(quantized.as_view(), &lossless_params)?;
        let decoded = webp.decode(&encoded)?;
        let score = Some(prepared_ref.score_distorted(decoded.as_view())?);
        let met_target = match (target, score) {
            (Some(t), Some(s)) => s >= t,
            (Some(_), None) => false,
            (None, _) => true,
        };

        let candidate = OptimizeResult {
            bytes: encoded,
            format: OutputFormat::Webp,
            content_class,
            width: view.width(),
            height: view.height(),
            quality: None,
            palette_bits: Some(bits),
            ssimulacra2: score,
            met_target,
            probes_used,
        };

        if met_target {
            return Ok(candidate);
        }

        best = match best {
            None => Some(candidate),
            Some(prev) => {
                if candidate.ssimulacra2.unwrap_or(0.0) > prev.ssimulacra2.unwrap_or(0.0) {
                    Some(candidate)
                } else {
                    Some(prev)
                }
            }
        };
    }

    best.ok_or_else(|| OxiimgError::Webp("palette ladder produced no candidates".to_owned()))
}

fn encode_avif_lane(
    view: ImageView<'_>,
    content_class: ContentClass,
    has_alpha: bool,
    opts: &OptimizeOptions,
    avif: &dyn AvifCodec,
    scorer: &dyn PerceptualScorer,
    prepared: Option<&dyn PreparedReference>,
) -> Result<OptimizeResult, OxiimgError> {
    let chroma = opts.chroma.unwrap_or_else(|| {
        if !has_alpha && content_class != ContentClass::Color {
            YuvFormat::Yuv400
        } else {
            YuvFormat::Yuv420
        }
    });
    let base_params = AvifParams {
        quality: opts.fixed_quality.unwrap_or(75),
        quality_alpha: opts.fixed_quality.unwrap_or(85),
        speed: opts.speed_preset.avif_speed(),
        tile_grid: opts.tile_grid,
        chroma,
        bit_depth: opts.bit_depth,
        tune: opts.tune,
        sharpness: None,
        enable_qm: None,
        threads: opts.threads,
        metadata: opts.effective_avif_metadata(),
    };

    if let Some(fixed_q) = opts.fixed_quality {
        let mut params = base_params;
        params.quality = fixed_q;
        let bytes = avif.encode(view, &params)?;
        let score = if can_score(view) && opts.target_ssimulacra2.is_some() {
            let decoded = avif.decode(&bytes)?;
            let s = match prepared {
                Some(prep) => prep.score_distorted(decoded.as_view())?,
                None => scorer.score(view, decoded.as_view())?,
            };
            Some(s)
        } else {
            None
        };
        let met_target = match (opts.target_ssimulacra2, score) {
            (Some(t), Some(s)) => s >= t,
            (Some(_), None) => false,
            (None, _) => true,
        };
        return Ok(OptimizeResult {
            bytes,
            format: OutputFormat::Avif,
            content_class,
            width: view.width(),
            height: view.height(),
            quality: Some(fixed_q),
            palette_bits: None,
            ssimulacra2: score,
            met_target,
            probes_used: 1,
        });
    }

    if let Some(target) = opts.target_ssimulacra2
        && can_score(view)
    {
        let owned_prepared = if prepared.is_none() {
            Some(scorer.prepare_reference(view)?)
        } else {
            None
        };
        let prepared_ref = prepared
            .or(owned_prepared.as_deref())
            .ok_or_else(|| OxiimgError::Metric("missing prepared reference".to_owned()))?;
        let search_cfg = SearchConfig {
            target_score: target,
            max_probes: opts.max_probes,
            ..Default::default()
        };
        let search = search_quality(&search_cfg, |q| {
            let mut params = base_params.clone();
            params.quality = q;
            let bytes = avif.encode(view, &params)?;
            let decoded = avif.decode(&bytes)?;
            let score = prepared_ref.score_distorted(decoded.as_view())?;
            let len = bytes.len();
            Ok((score, len, bytes))
        })?;
        return Ok(OptimizeResult {
            bytes: search.best.payload,
            format: OutputFormat::Avif,
            content_class,
            width: view.width(),
            height: view.height(),
            quality: Some(search.best.quality),
            palette_bits: None,
            ssimulacra2: Some(search.best.score),
            met_target: search.met_target,
            probes_used: search.probes_used,
        });
    }

    let bytes = avif.encode(view, &base_params)?;
    Ok(OptimizeResult {
        bytes,
        format: OutputFormat::Avif,
        content_class,
        width: view.width(),
        height: view.height(),
        quality: Some(base_params.quality),
        palette_bits: None,
        ssimulacra2: None,
        met_target: opts.target_ssimulacra2.is_none(),
        probes_used: 1,
    })
}

fn encode_webp_lossy_lane(
    view: ImageView<'_>,
    content_class: ContentClass,
    opts: &OptimizeOptions,
    webp: &dyn WebpCodec,
    scorer: &dyn PerceptualScorer,
    prepared: Option<&dyn PreparedReference>,
) -> Result<OptimizeResult, OxiimgError> {
    let base_params = WebpLossyParams {
        quality: f32::from(opts.fixed_quality.unwrap_or(82)),
        alpha_quality: opts.fixed_quality.unwrap_or(85),
        method: opts.speed_preset.webp_lossy_method(),
        sharp_yuv: true,
        metadata: opts.effective_webp_metadata(),
    };

    if let Some(fixed_q) = opts.fixed_quality {
        let mut params = base_params;
        params.quality = f32::from(fixed_q);
        let bytes = webp.encode_lossy(view, &params)?;
        let score = if can_score(view) && opts.target_ssimulacra2.is_some() {
            let decoded = webp.decode(&bytes)?;
            let s = match prepared {
                Some(prep) => prep.score_distorted(decoded.as_view())?,
                None => scorer.score(view, decoded.as_view())?,
            };
            Some(s)
        } else {
            None
        };
        let met_target = match (opts.target_ssimulacra2, score) {
            (Some(t), Some(s)) => s >= t,
            (Some(_), None) => false,
            (None, _) => true,
        };
        return Ok(OptimizeResult {
            bytes,
            format: OutputFormat::Webp,
            content_class,
            width: view.width(),
            height: view.height(),
            quality: Some(fixed_q),
            palette_bits: None,
            ssimulacra2: score,
            met_target,
            probes_used: 1,
        });
    }

    if let Some(target) = opts.target_ssimulacra2
        && can_score(view)
    {
        let owned_prepared = if prepared.is_none() {
            Some(scorer.prepare_reference(view)?)
        } else {
            None
        };
        let prepared_ref = prepared
            .or(owned_prepared.as_deref())
            .ok_or_else(|| OxiimgError::Metric("missing prepared reference".to_owned()))?;
        let search_cfg = SearchConfig {
            target_score: target,
            q_min: 30,
            q_max: 98,
            max_probes: opts.max_probes,
            ..Default::default()
        };
        let search = search_quality(&search_cfg, |q| {
            let mut params = base_params.clone();
            params.quality = f32::from(q);
            let bytes = webp.encode_lossy(view, &params)?;
            let decoded = webp.decode(&bytes)?;
            let score = prepared_ref.score_distorted(decoded.as_view())?;
            let len = bytes.len();
            Ok((score, len, bytes))
        })?;
        return Ok(OptimizeResult {
            bytes: search.best.payload,
            format: OutputFormat::Webp,
            content_class,
            width: view.width(),
            height: view.height(),
            quality: Some(search.best.quality),
            palette_bits: None,
            ssimulacra2: Some(search.best.score),
            met_target: search.met_target,
            probes_used: search.probes_used,
        });
    }

    let bytes = webp.encode_lossy(view, &base_params)?;
    Ok(OptimizeResult {
        bytes,
        format: OutputFormat::Webp,
        content_class,
        width: view.width(),
        height: view.height(),
        quality: Some(base_params.quality as u8),
        palette_bits: None,
        ssimulacra2: None,
        met_target: opts.target_ssimulacra2.is_none(),
        probes_used: 1,
    })
}
