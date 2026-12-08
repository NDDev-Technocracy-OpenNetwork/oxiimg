#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use oxiimg::{
    ContentClass, DualEncodeOptions, EncodeMode, OptimizeOptions, OutputFormat, PixelFormat,
    PreviewOptions, SpeedPreset, classify_image, decode_image, encode_dual, generate_preview,
    optimize_pixels,
};
use serde::Serialize;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "oxiimg",
    version,
    about = "Perceptual AVIF and WebP optimizer for images and PDF pages (https://nddev.ai)."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum FormatArg {
    Auto,
    Avif,
    Webp,
    #[value(name = "webp-ll")]
    WebpLl,
}

impl From<FormatArg> for EncodeMode {
    fn from(value: FormatArg) -> Self {
        match value {
            FormatArg::Auto => Self::Auto,
            FormatArg::Avif => Self::Avif,
            FormatArg::Webp => Self::WebpLossy,
            FormatArg::WebpLl => Self::WebpLosslessPalette,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PresetArg {
    Archive,
    Balanced,
    #[value(name = "fast-wire")]
    FastWire,
}

impl From<PresetArg> for SpeedPreset {
    fn from(value: PresetArg) -> Self {
        match value {
            PresetArg::Archive => Self::Archive,
            PresetArg::Balanced => Self::Balanced,
            PresetArg::FastWire => Self::FastWire,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Optimize an image to AVIF or WebP using perceptual SSIMULACRA2 targeting.
    Optimize {
        /// Path to the input image (PNG, JPEG, WebP, AVIF, GIF, BMP, TIFF).
        input: PathBuf,
        /// Output file path.
        #[arg(short = 'o', long = "output")]
        output: PathBuf,
        /// Target format or adaptive routing mode.
        #[arg(long, value_enum, default_value_t = FormatArg::Auto)]
        format: FormatArg,
        /// Minimum perceptual SSIMULACRA2 score target.
        #[arg(long = "target-ssim2", default_value_t = 80.5)]
        target_ssim2: f64,
        /// Speed-versus-compression preset.
        #[arg(long, value_enum, default_value_t = PresetArg::Balanced)]
        preset: PresetArg,
        /// Optional fixed encoder quality (0..=100), bypassing perceptual search.
        #[arg(long)]
        quality: Option<u8>,
        /// Optional path to emit a fast-paint WebP preview (<= 480px wide).
        #[arg(long)]
        preview: Option<PathBuf>,
        /// Emit machine-readable JSON statistics to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Emit both AVIF (2x2 tiled) and WebP from one lossless decode.
    Dual {
        /// Path to the input image.
        input: PathBuf,
        /// Output path for the AVIF file.
        #[arg(long)]
        avif: PathBuf,
        /// Output path for the WebP file.
        #[arg(long)]
        webp: PathBuf,
        /// Minimum perceptual SSIMULACRA2 score target.
        #[arg(long = "target-ssim2", default_value_t = 80.5)]
        target_ssim2: f64,
        /// Speed-versus-compression preset.
        #[arg(long, value_enum, default_value_t = PresetArg::Balanced)]
        preset: PresetArg,
        /// Emit machine-readable JSON statistics to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Render PDF pages explicitly and optimize each page into AVIF or WebP (requires `pdf` feature).
    Pdf {
        /// Path to the input PDF file.
        input: PathBuf,
        /// Output directory for optimized page images.
        #[arg(short = 'o', long = "output")]
        output_dir: PathBuf,
        /// Rasterization DPI (ignored when `--max-dim` is provided).
        #[arg(long, default_value_t = 150.0)]
        dpi: f32,
        /// Target long-edge dimension in pixels.
        #[arg(long = "max-dim")]
        max_dim: Option<u32>,
        /// Target format or adaptive routing mode.
        #[arg(long, value_enum, default_value_t = FormatArg::Auto)]
        format: FormatArg,
        /// Minimum perceptual SSIMULACRA2 score target.
        #[arg(long = "target-ssim2", default_value_t = 80.5)]
        target_ssim2: f64,
        /// Speed-versus-compression preset.
        #[arg(long, value_enum, default_value_t = PresetArg::Balanced)]
        preset: PresetArg,
        /// Also generate fast-paint WebP previews alongside each page.
        #[arg(long)]
        preview: bool,
        /// Optional 1-based inclusive page range (for example `1..=5` or `2`).
        #[arg(long)]
        pages: Option<String>,
        /// Maximum number of pages permitted in one run.
        #[arg(long = "max-pages", default_value_t = 500)]
        max_pages: usize,
        /// Emit machine-readable JSON statistics to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Inspect an image's dimensions, pixel format, and content classification.
    Inspect {
        /// Path to the input image.
        input: PathBuf,
        /// Emit machine-readable JSON statistics to stdout.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct OptimizeReport {
    input_bytes: usize,
    output_bytes: usize,
    format: OutputFormat,
    content_class: ContentClass,
    width: u32,
    height: u32,
    quality: Option<u8>,
    palette_bits: Option<u8>,
    ssimulacra2: Option<f64>,
    met_target: bool,
    probes_used: usize,
    preview_bytes: Option<usize>,
}

#[derive(Debug, Serialize)]
struct DualReport {
    input_bytes: usize,
    width: u32,
    height: u32,
    avif_bytes: usize,
    avif_quality: Option<u8>,
    avif_ssimulacra2: Option<f64>,
    webp_bytes: usize,
    webp_quality: Option<u8>,
    webp_ssimulacra2: Option<f64>,
}

#[derive(Debug, Serialize)]
struct InspectReport {
    width: u32,
    height: u32,
    pixel_format: PixelFormat,
    content_class: ContentClass,
    is_grayscale: bool,
    has_alpha: bool,
    near_bw_ratio: f64,
    unique_luma_levels: u16,
}

#[cfg(feature = "pdf")]
#[derive(Debug, Serialize)]
struct PdfPageReport {
    page_index: usize,
    output_path: String,
    output_bytes: usize,
    format: OutputFormat,
    content_class: ContentClass,
    width: u32,
    height: u32,
    ssimulacra2: Option<f64>,
    met_target: bool,
    preview_path: Option<String>,
    preview_bytes: Option<usize>,
}

#[cfg(feature = "pdf")]
#[derive(Debug, Serialize)]
struct PdfReport {
    pages_processed: usize,
    total_output_bytes: usize,
    pages: Vec<PdfPageReport>,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

fn main() -> Result<()> {
    init_tracing();
    let cli = Cli::parse();

    match cli.command {
        Commands::Optimize {
            input,
            output,
            format,
            target_ssim2,
            preset,
            quality,
            preview,
            json,
        } => {
            let input_bytes =
                fs::read(&input).with_context(|| format!("failed to read {}", input.display()))?;
            let decoded = decode_image(&input_bytes)
                .with_context(|| format!("failed to decode {}", input.display()))?;
            let opts = OptimizeOptions {
                mode: format.into(),
                target_ssimulacra2: Some(target_ssim2),
                fixed_quality: quality,
                speed_preset: preset.into(),
                ..Default::default()
            };
            let result = optimize_pixels(decoded.as_view(), &opts)?;
            if let Some(parent) = output.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            fs::write(&output, &result.bytes)
                .with_context(|| format!("failed to write {}", output.display()))?;

            let preview_bytes = if let Some(preview_path) = preview {
                let prev = generate_preview(decoded.as_view(), &PreviewOptions::default())?;
                if let Some(parent) = preview_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&preview_path, &prev.bytes)
                    .with_context(|| format!("failed to write {}", preview_path.display()))?;
                Some(prev.bytes.len())
            } else {
                None
            };

            let report = OptimizeReport {
                input_bytes: input_bytes.len(),
                output_bytes: result.bytes.len(),
                format: result.format,
                content_class: result.content_class,
                width: result.width,
                height: result.height,
                quality: result.quality,
                palette_bits: result.palette_bits,
                ssimulacra2: result.ssimulacra2,
                met_target: result.met_target,
                probes_used: result.probes_used,
                preview_bytes,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "wrote {} ({:?}, {}x{}, {} -> {} bytes, ssim2={:?}, probes={})",
                    output.display(),
                    report.format,
                    report.width,
                    report.height,
                    report.input_bytes,
                    report.output_bytes,
                    report.ssimulacra2,
                    report.probes_used
                );
            }
        }
        Commands::Dual {
            input,
            avif,
            webp,
            target_ssim2,
            preset,
            json,
        } => {
            let input_bytes =
                fs::read(&input).with_context(|| format!("failed to read {}", input.display()))?;
            let decoded = decode_image(&input_bytes)
                .with_context(|| format!("failed to decode {}", input.display()))?;
            let speed_preset: SpeedPreset = preset.into();
            let opts = DualEncodeOptions {
                avif: OptimizeOptions {
                    mode: EncodeMode::Avif,
                    target_ssimulacra2: Some(target_ssim2),
                    speed_preset,
                    ..Default::default()
                },
                webp: OptimizeOptions {
                    mode: EncodeMode::WebpLossy,
                    target_ssimulacra2: Some(target_ssim2),
                    speed_preset,
                    ..Default::default()
                },
            };
            let dual = encode_dual(decoded.as_view(), &opts)?;
            if let Some(parent) = avif.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            if let Some(parent) = webp.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            fs::write(&avif, &dual.avif.bytes)
                .with_context(|| format!("failed to write {}", avif.display()))?;
            fs::write(&webp, &dual.webp.bytes)
                .with_context(|| format!("failed to write {}", webp.display()))?;

            let report = DualReport {
                input_bytes: input_bytes.len(),
                width: decoded.width(),
                height: decoded.height(),
                avif_bytes: dual.avif.bytes.len(),
                avif_quality: dual.avif.quality,
                avif_ssimulacra2: dual.avif.ssimulacra2,
                webp_bytes: dual.webp.bytes.len(),
                webp_quality: dual.webp.quality,
                webp_ssimulacra2: dual.webp.ssimulacra2,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "wrote AVIF {} ({} bytes) and WebP {} ({} bytes)",
                    avif.display(),
                    report.avif_bytes,
                    webp.display(),
                    report.webp_bytes
                );
            }
        }
        Commands::Pdf {
            input,
            output_dir,
            dpi,
            max_dim,
            format,
            target_ssim2,
            preset,
            preview,
            pages,
            max_pages,
            json,
        } => {
            handle_pdf_command(
                input,
                output_dir,
                dpi,
                max_dim,
                format,
                target_ssim2,
                preset,
                preview,
                pages,
                max_pages,
                json,
            )?;
        }
        Commands::Inspect { input, json } => {
            let input_bytes =
                fs::read(&input).with_context(|| format!("failed to read {}", input.display()))?;
            let decoded = decode_image(&input_bytes)
                .with_context(|| format!("failed to decode {}", input.display()))?;
            let stats = classify_image(decoded.as_view());
            let report = InspectReport {
                width: decoded.width(),
                height: decoded.height(),
                pixel_format: decoded.format(),
                content_class: stats.class,
                is_grayscale: stats.is_grayscale,
                has_alpha: stats.has_alpha,
                near_bw_ratio: stats.near_bw_ratio,
                unique_luma_levels: stats.unique_luma_levels,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "{}: {}x{} {:?} class={:?} grayscale={} alpha={} near_bw_ratio={:.4} unique_luma={}",
                    input.display(),
                    report.width,
                    report.height,
                    report.pixel_format,
                    report.content_class,
                    report.is_grayscale,
                    report.has_alpha,
                    report.near_bw_ratio,
                    report.unique_luma_levels
                );
            }
        }
    }

    Ok(())
}

#[cfg(feature = "pdf")]
#[allow(clippy::too_many_arguments)]
fn handle_pdf_command(
    input: PathBuf,
    output_dir: PathBuf,
    dpi: f32,
    max_dim: Option<u32>,
    format: FormatArg,
    target_ssim2: f64,
    preset: PresetArg,
    preview: bool,
    pages: Option<String>,
    max_pages: usize,
    json: bool,
) -> Result<()> {
    let page_range = match pages {
        Some(spec) => Some(parse_one_based_range(&spec)?),
        None => None,
    };
    let pdf_bytes =
        fs::read(&input).with_context(|| format!("failed to read {}", input.display()))?;
    let opts = oxiimg::PdfRenderOptions {
        dpi: Some(dpi),
        target_long_edge_px: max_dim,
        page_range,
        max_pages,
        optimize: OptimizeOptions {
            mode: format.into(),
            target_ssimulacra2: Some(target_ssim2),
            speed_preset: preset.into(),
            ..Default::default()
        },
        preview: preview.then(PreviewOptions::default),
        ..Default::default()
    };

    let page_results = oxiimg::optimize_pdf(&pdf_bytes, &opts)?;
    fs::create_dir_all(&output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;

    let mut page_reports = Vec::with_capacity(page_results.len());
    let mut total_output_bytes = 0usize;
    for page in page_results {
        let ext = page.optimized.format.extension();
        let file_name = format!("page-{:04}.{ext}", page.page_index + 1);
        let out_path = output_dir.join(file_name);
        fs::write(&out_path, &page.optimized.bytes)
            .with_context(|| format!("failed to write {}", out_path.display()))?;
        total_output_bytes += page.optimized.bytes.len();

        let (preview_path, preview_bytes) = if let Some(prev) = page.preview {
            let p_path = output_dir.join(format!("page-{:04}-preview.webp", page.page_index + 1));
            fs::write(&p_path, &prev.bytes)
                .with_context(|| format!("failed to write {}", p_path.display()))?;
            (Some(p_path.display().to_string()), Some(prev.bytes.len()))
        } else {
            (None, None)
        };

        page_reports.push(PdfPageReport {
            page_index: page.page_index,
            output_path: out_path.display().to_string(),
            output_bytes: page.optimized.bytes.len(),
            format: page.optimized.format,
            content_class: page.optimized.content_class,
            width: page.optimized.width,
            height: page.optimized.height,
            ssimulacra2: page.optimized.ssimulacra2,
            met_target: page.optimized.met_target,
            preview_path,
            preview_bytes,
        });
    }

    let report = PdfReport {
        pages_processed: page_reports.len(),
        total_output_bytes,
        pages: page_reports,
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "processed {} PDF pages into {} ({} total bytes)",
            report.pages_processed,
            output_dir.display(),
            report.total_output_bytes
        );
    }
    Ok(())
}

#[cfg(feature = "pdf")]
fn parse_one_based_range(spec: &str) -> Result<std::ops::RangeInclusive<usize>> {
    if let Some((start_s, end_s)) = spec.split_once("..=") {
        let start: usize = start_s
            .trim()
            .parse()
            .with_context(|| format!("invalid page range start in `{spec}`"))?;
        let end: usize = end_s
            .trim()
            .parse()
            .with_context(|| format!("invalid page range end in `{spec}`"))?;
        anyhow::ensure!(
            start >= 1 && end >= start,
            "page range `{spec}` must be 1-based with start <= end"
        );
        return Ok((start - 1)..=(end - 1));
    }
    let single: usize = spec
        .trim()
        .parse()
        .with_context(|| format!("invalid page index `{spec}`"))?;
    anyhow::ensure!(single >= 1, "page index `{spec}` must be >= 1");
    Ok((single - 1)..=(single - 1))
}

#[cfg(not(feature = "pdf"))]
#[allow(clippy::too_many_arguments)]
fn handle_pdf_command(
    _input: PathBuf,
    _output_dir: PathBuf,
    _dpi: f32,
    _max_dim: Option<u32>,
    _format: FormatArg,
    _target_ssim2: f64,
    _preset: PresetArg,
    _preview: bool,
    _pages: Option<String>,
    _max_pages: usize,
    _json: bool,
) -> Result<()> {
    anyhow::bail!(
        "PDF support is disabled in this build; rebuild with `cargo build --features pdf`"
    );
}
