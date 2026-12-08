//! Optional pure-Rust PDF page rendering and optimization powered by `hayro`.
//!
//! Rasterization is strictly explicit opt-in and enforces caller-configured page count and
//! per-page pixel limits before allocating raster buffers.

use std::ops::RangeInclusive;
use std::sync::Arc;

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

/// Options controlling PDF page rasterization and image optimization.
#[derive(Debug, Clone)]
pub struct PdfRenderOptions {
    /// Target rasterization DPI (default `Some(150.0)`; PDF user space is 72 DPI).
    pub dpi: Option<f32>,
    /// Optional target long-edge dimension in pixels; overrides `dpi` when set.
    pub target_long_edge_px: Option<u32>,
    /// Optional 0-based inclusive page index range (`None` renders every page).
    pub page_range: Option<RangeInclusive<usize>>,
    /// Maximum number of pages permitted in one call (OOM and timeout guard; default `500`).
    pub max_pages: usize,
    /// Maximum rendered pixels (`width * height`) allowed per page (default `64_000_000`).
    pub max_pixels_per_page: u64,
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
            max_pages: 500,
            max_pixels_per_page: 64_000_000,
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
/// (`Rgb8` on opaque white background), enforcing [`PdfRenderOptions::max_pixels_per_page`].
///
/// # Errors
///
/// Returns [`OxiimgError`] if parsing fails, `page_index` is out of range, or resource limits
/// are exceeded.
pub fn render_pdf_page(
    pdf_bytes: &[u8],
    page_index: usize,
    opts: &PdfRenderOptions,
) -> Result<PixelBuffer, OxiimgError> {
    validate_pdf_options(opts)?;
    let pdf = load_pdf(pdf_bytes)?;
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
/// # Errors
///
/// Returns [`OxiimgError`] if parsing fails, page count exceeds [`PdfRenderOptions::max_pages`],
/// any page exceeds [`PdfRenderOptions::max_pixels_per_page`], or optimization fails.
pub fn optimize_pdf(
    pdf_bytes: &[u8],
    opts: &PdfRenderOptions,
) -> Result<Vec<PdfPageResult>, OxiimgError> {
    validate_pdf_options(opts)?;
    let pdf = load_pdf(pdf_bytes)?;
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

fn load_pdf(pdf_bytes: &[u8]) -> Result<Pdf, OxiimgError> {
    if pdf_bytes.is_empty() {
        return Err(OxiimgError::Pdf("PDF input is empty".to_owned()));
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

    let target_w = (pt_w * scale).floor().max(1.0) as u64;
    let target_h = (pt_h * scale).floor().max(1.0) as u64;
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
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[px[0], px[1], px[2]]);
    }
    PixelBuffer::new(rgb, width, height, PixelFormat::Rgb8)
}
