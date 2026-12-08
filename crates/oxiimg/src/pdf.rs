//! Optional pure-Rust PDF page rendering and optimization powered by `hayro`.
//!
//! Rasterization is strictly explicit opt-in and enforces caller-configured input-byte,
//! page-count, per-page pixel, and cumulative wall-clock duration limits before rasterizing each
//! page.
//!
//! **Cooperative rendering limit note:** Single-page interpretation and CPU rasterization inside
//! `hayro::render` is non-preemptable in-process. `max_total_duration` is checked cooperatively
//! between pages. When processing untrusted or potentially hostile PDFs, combine these caps with
//! OS process memory limits and external process timeouts.

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

use crate::error::OxiimgError;
use crate::pipeline::{
    OptimizeOptions, OptimizeResult, PreviewOptions, PreviewResult, generate_preview,
    optimize_pixels,
};
use crate::pixels::{PixelBuffer, PixelFormat};

/// Default maximum input PDF byte length accepted (`128 MiB`).
pub const DEFAULT_MAX_PDF_INPUT_BYTES: usize = 128 * 1024 * 1024;

/// Options controlling PDF page rasterization and image optimization.
#[derive(Debug, Clone)]
pub struct PdfRenderOptions {
    /// Target rasterization DPI (default `Some(150.0)`; PDF user space is 72 DPI).
    pub dpi: Option<f32>,
    /// Optional target long-edge dimension in pixels; overrides `dpi` when set.
    pub target_long_edge_px: Option<u32>,
    /// Optional 0-based inclusive page index range (`None` renders every page).
    pub page_range: Option<RangeInclusive<usize>>,
    /// Maximum input PDF size in bytes accepted before parsing (default `128 MiB`).
    pub max_input_bytes: usize,
    /// Maximum number of pages permitted in one call (default `500`).
    pub max_pages: usize,
    /// Maximum rendered pixels (`width * height`) allowed per page (default `64_000_000`).
    pub max_pixels_per_page: u64,
    /// Optional cumulative wall-clock budget checked cooperatively before each page in
    /// [`optimize_pdf`].
    pub max_total_duration: Option<Duration>,
    /// Image optimization options applied to each rendered page.
    pub optimize: OptimizeOptions,
    /// Optional fast-paint preview generation for each page.
    pub preview: Option<PreviewOptions>,
}

impl Default for PdfRenderOptions {
    fn default() -> Self {
        Self {
            dpi: Some(150.0),
            target_long_edge_px: None,
            page_range: None,
            max_input_bytes: DEFAULT_MAX_PDF_INPUT_BYTES,
            max_pages: 500,
            max_pixels_per_page: 64_000_000,
            max_total_duration: None,
            optimize: OptimizeOptions::default(),
            preview: None,
        }
    }
}

/// Optimized result for a single rendered PDF page.
#[derive(Debug, Clone)]
pub struct PdfPageResult {
    /// 0-based page index in the source PDF.
    pub page_index: usize,
    /// Optimized AVIF or WebP output for this page.
    pub optimized: OptimizeResult,
    /// Optional preview WebP output when [`PdfRenderOptions::preview`] was enabled.
    pub preview: Option<PreviewResult>,
}

/// Explicitly renders a single 0-based page from `pdf_bytes` into a packed [`PixelBuffer`]
/// (`Rgb8` on opaque white background), enforcing [`PdfRenderOptions::max_input_bytes`] and
/// [`PdfRenderOptions::max_pixels_per_page`].
///
/// Single-page rendering inside `hayro::render` is non-preemptable in-process; bound untrusted
/// PDFs with OS process limits and timeouts in addition to these options.
///
/// # Errors
///
/// Returns [`OxiimgError`] if parsing fails, `page_index` is out of range, scaled page
/// dimensions truncate below `1x1` pixel, or resource limits are exceeded.
pub fn render_pdf_page(
    pdf_bytes: &[u8],
    page_index: usize,
    opts: &PdfRenderOptions,
) -> Result<PixelBuffer, OxiimgError> {
    validate_pdf_options(opts)?;
    let pdf = load_pdf(pdf_bytes, opts.max_input_bytes)?;
    let pages = pdf.pages();
    let page = pages.get(page_index).ok_or_else(|| {
        OxiimgError::Pdf(format!(
            "page index {page_index} out of bounds (document has {} pages)",
            pages.len()
        ))
    })?;

    let cache = RenderCache::new();
    render_single_page(page, &cache, opts)
}

/// Renders and optimizes selected pages of a PDF document using `hayro` and `oxiimg`.
///
/// Enforces [`PdfRenderOptions::max_input_bytes`], [`PdfRenderOptions::max_pages`],
/// [`PdfRenderOptions::max_pixels_per_page`], and cooperative [`PdfRenderOptions::max_total_duration`]
/// checks before each page. Single-page rendering inside `hayro::render` is non-preemptable
/// in-process; bound untrusted PDFs with OS process limits and timeouts as well.
///
/// # Errors
///
/// Returns [`OxiimgError`] if parsing fails, input size/page count/pixel/duration caps are
/// exceeded, scaled page dimensions truncate below `1x1`, or optimization fails.
pub fn optimize_pdf(
    pdf_bytes: &[u8],
    opts: &PdfRenderOptions,
) -> Result<Vec<PdfPageResult>, OxiimgError> {
    validate_pdf_options(opts)?;
    let started = Instant::now();
    let pdf = load_pdf(pdf_bytes, opts.max_input_bytes)?;
    let pages = pdf.pages();
    if pages.is_empty() {
        return Err(OxiimgError::Pdf("PDF document has zero pages".to_owned()));
    }

    let indices: Vec<usize> = match &opts.page_range {
        Some(range) => {
            if *range.start() >= pages.len() {
                return Err(OxiimgError::Pdf(format!(
                    "page range start {} exceeds page count {}",
                    range.start(),
                    pages.len()
                )));
            }
            let end = (*range.end()).min(pages.len() - 1);
            (*range.start()..=end).collect()
        }
        None => (0..pages.len()).collect(),
    };

    if indices.len() > opts.max_pages {
        return Err(OxiimgError::ResourceLimit(format!(
            "requested {} PDF pages exceeds max_pages limit ({})",
            indices.len(),
            opts.max_pages
        )));
    }

    let cache = RenderCache::new();
    let mut results = Vec::with_capacity(indices.len());
    for page_index in indices {
        if let Some(limit) = opts.max_total_duration
            && started.elapsed() >= limit
        {
            return Err(OxiimgError::ResourceLimit(format!(
                "PDF processing exceeded max_total_duration ({limit:?}) before page {page_index}"
            )));
        }
        let buffer = render_single_page(&pages[page_index], &cache, opts)?;
        let view = buffer.as_view();
        let optimized = optimize_pixels(view, &opts.optimize)?;
        let preview = match &opts.preview {
            Some(preview_opts) => Some(generate_preview(view, preview_opts)?),
            None => None,
        };
        results.push(PdfPageResult {
            page_index,
            optimized,
            preview,
        });
    }
    Ok(results)
}

fn validate_pdf_options(opts: &PdfRenderOptions) -> Result<(), OxiimgError> {
    if opts.max_input_bytes == 0 {
        return Err(OxiimgError::InvalidParameter {
            name: "max_input_bytes",
            detail: "max_input_bytes must be non-zero".to_owned(),
        });
    }
    if opts.max_pages == 0 {
        return Err(OxiimgError::InvalidParameter {
            name: "max_pages",
            detail: "max_pages must be non-zero".to_owned(),
        });
    }
    if opts.max_pixels_per_page == 0 {
        return Err(OxiimgError::InvalidParameter {
            name: "max_pixels_per_page",
            detail: "max_pixels_per_page must be non-zero".to_owned(),
        });
    }
    if let Some(dpi) = opts.dpi
        && (!dpi.is_finite() || dpi <= 0.0)
    {
        return Err(OxiimgError::InvalidParameter {
            name: "dpi",
            detail: format!("{dpi} must be positive and finite"),
        });
    }
    if opts.target_long_edge_px == Some(0) {
        return Err(OxiimgError::InvalidParameter {
            name: "target_long_edge_px",
            detail: "target_long_edge_px must be non-zero".to_owned(),
        });
    }
    Ok(())
}

fn load_pdf(pdf_bytes: &[u8], max_input_bytes: usize) -> Result<Pdf, OxiimgError> {
    if pdf_bytes.is_empty() {
        return Err(OxiimgError::Pdf("PDF input is empty".to_owned()));
    }
    if pdf_bytes.len() > max_input_bytes {
        return Err(OxiimgError::ResourceLimit(format!(
            "PDF input size {} bytes exceeds max_input_bytes ({max_input_bytes})",
            pdf_bytes.len()
        )));
    }
    Pdf::new(Arc::new(pdf_bytes.to_vec()))
        .map_err(|err| OxiimgError::Pdf(format!("failed to parse PDF: {err:?}")))
}

fn render_single_page<'a>(
    page: &'a hayro::hayro_syntax::page::Page<'a>,
    cache: &RenderCache<'a>,
    opts: &PdfRenderOptions,
) -> Result<PixelBuffer, OxiimgError> {
    let (pt_w, pt_h) = page.render_dimensions();
    if !pt_w.is_finite() || !pt_h.is_finite() || pt_w <= 0.0 || pt_h <= 0.0 {
        return Err(OxiimgError::Pdf(format!(
            "invalid PDF page dimensions: {pt_w}x{pt_h}"
        )));
    }

    let scale = if let Some(long_edge) = opts.target_long_edge_px {
        (long_edge as f32) / pt_w.max(pt_h)
    } else {
        opts.dpi.unwrap_or(150.0) / 72.0
    };

    let scaled_w = pt_w * scale;
    let scaled_h = pt_h * scale;
    if !scaled_w.is_finite() || !scaled_h.is_finite() || scaled_w < 1.0 || scaled_h < 1.0 {
        return Err(OxiimgError::InvalidParameter {
            name: "dpi/target_long_edge_px",
            detail: format!(
                "scaled PDF page dimensions {scaled_w:.3}x{scaled_h:.3} px truncate below 1x1"
            ),
        });
    }

    let target_w = scaled_w.floor() as u64;
    let target_h = scaled_h.floor() as u64;
    let target_pixels = target_w.saturating_mul(target_h);
    if target_w > u64::from(u16::MAX)
        || target_h > u64::from(u16::MAX)
        || target_pixels > opts.max_pixels_per_page
    {
        return Err(OxiimgError::ResourceLimit(format!(
            "rendered PDF page {target_w}x{target_h} ({target_pixels} px) exceeds max_pixels_per_page ({})",
            opts.max_pixels_per_page
        )));
    }

    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    let pixmap_settings = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };

    let pixmap = render(
        page,
        cache,
        &interpreter_settings,
        &render_settings,
        &pixmap_settings,
    );
    let width = u32::from(pixmap.width());
    let height = u32::from(pixmap.height());
    if width == 0 || height == 0 {
        return Err(OxiimgError::Pdf("rendered PDF pixmap was empty".to_owned()));
    }

    // Background is opaque WHITE so every rendered pixel has alpha == 255 and premultiplied RGB
    // matches straight RGB directly.
    let rgba = pixmap.data_as_u8_slice();
    let mut rgb = Vec::with_capacity(
        (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(3),
    );
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[px[0], px[1], px[2]]);
    }
    PixelBuffer::new(rgb, width, height, PixelFormat::Rgb8)
}
