#![forbid(unsafe_code)]

use std::io::Cursor;
use std::time::Instant;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use oxiimg::{
    AvifBackend, AvifCodec, AvifParams, AvifTune, ContentClass, EncodeMode, ImageView,
    OptimizeOptions, OutputFormat, PerceptualScorer, PixelBuffer, PixelFormat, PreparedReference,
    SpeedPreset, Ssimulacra2Scorer, WebpBackend, WebpCodec, YuvFormat, classify_image,
    optimize_pixels,
};
use serde::Serialize;
use ssimulacra2::{ColorPrimaries, Rgb, TransferCharacteristic, compute_frame_ssimulacra2};

const TARGET_SSIM2: f64 = 80.5;
const DECODE_ITERS: usize = 5;

#[derive(Debug, Serialize)]
struct BenchReport {
    environment: EnvironmentInfo,
    target_ssimulacra2: f64,
    scale: f64,
    images: Vec<ImageBenchSection>,
    fast_wire: FastWireSection,
    scorer_microbench: ScorerMicrobenchSection,
}

#[derive(Debug, Serialize)]
struct EnvironmentInfo {
    os: String,
    arch: String,
    logical_cpus: usize,
    cpu_model: Option<String>,
}

#[derive(Debug, Serialize)]
struct ImageBenchSection {
    name: String,
    width: u32,
    height: u32,
    pixel_format: PixelFormat,
    content_class: ContentClass,
    png_bytes: usize,
    rows: Vec<ModeBenchRow>,
}

#[derive(Debug, Serialize)]
struct ModeBenchRow {
    mode: String,
    output_detail: String,
    bytes: usize,
    savings_vs_png_pct: f64,
    encode_ms: f64,
    decode_ms: f64,
    probes_used: usize,
    ssimulacra2: f64,
    met_target: bool,
}

#[derive(Debug, Serialize)]
struct FastWireSection {
    name: String,
    width: u32,
    height: u32,
    png_bytes: usize,
    rows: Vec<ModeBenchRow>,
}

#[derive(Debug, Serialize)]
struct ScorerMicrobenchSection {
    image: String,
    width: u32,
    height: u32,
    probes: usize,
    rows: Vec<ScorerBenchRow>,
    prepared_vs_single_max_delta: f64,
}

#[derive(Debug, Serialize)]
struct ScorerBenchRow {
    scorer: String,
    total_ms: f64,
    per_probe_ms: f64,
    speedup_vs_oracle: f64,
    max_delta_vs_oracle: f64,
}

fn main() {
    let mut json_output = false;
    let mut scale = 1.0_f64;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json_output = true,
            "--quick" => scale = 0.25,
            "--scale" => {
                let val = args
                    .next()
                    .expect("--scale requires a numeric factor in (0.05..=1.0]");
                scale = val
                    .parse::<f64>()
                    .expect("--scale must be a finite floating-point number");
                assert!(
                    (0.05..=1.0).contains(&scale),
                    "--scale must be within 0.05..=1.0"
                );
            }
            "--help" | "-h" => {
                eprintln!(
                    "Usage: cargo run --release --example bench_suite -- [--json] [--quick] [--scale <0.05..=1.0>]"
                );
                return;
            }
            other => panic!("unknown argument: {other}"),
        }
    }

    let env_info = detect_environment();

    let (st_w, st_h) = scaled_dims(1600, 2200, scale);
    let (gp_w, gp_h) = scaled_dims(1600, 1200, scale);
    let (cp_w, cp_h) = scaled_dims(1600, 1200, scale);

    let scanned_text = generate_scanned_text(st_w, st_h);
    let grayscale_photo = generate_grayscale_photo(gp_w, gp_h);
    let color_photo = generate_color_photo(cp_w, cp_h);

    let images = vec![
        benchmark_image(
            &format!("scanned_text_{st_w}x{st_h}"),
            scanned_text.as_view(),
        ),
        benchmark_image(
            &format!("grayscale_photo_{gp_w}x{gp_h}"),
            grayscale_photo.as_view(),
        ),
        benchmark_image(&format!("color_photo_{cp_w}x{cp_h}"), color_photo.as_view()),
    ];

    let wire_color = generate_color_photo(st_w, st_h);
    let fast_wire = benchmark_fast_wire(&format!("color_wire_{st_w}x{st_h}"), wire_color.as_view());

    let scorer_microbench =
        benchmark_scorers(&format!("color_photo_{cp_w}x{cp_h}"), color_photo.as_view());

    let report = BenchReport {
        environment: env_info,
        target_ssimulacra2: TARGET_SSIM2,
        scale,
        images,
        fast_wire,
        scorer_microbench,
    };

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("JSON serialization should succeed")
        );
    } else {
        print_markdown(&report);
    }
}

fn scaled_dims(width: u32, height: u32, scale: f64) -> (u32, u32) {
    let w = ((f64::from(width) * scale).round() as u32).max(64) & !1;
    let h = ((f64::from(height) * scale).round() as u32).max(64) & !1;
    (w, h)
}

fn detect_environment() -> EnvironmentInfo {
    let logical_cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let cpu_model = read_linux_cpu_model();
    EnvironmentInfo {
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        logical_cpus,
        cpu_model,
    }
}

fn read_linux_cpu_model() -> Option<String> {
    let text = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("model name")
            && let Some((_, value)) = rest.split_once(':')
        {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Deterministic near-bilevel scanned text page (`Gray8`) with subtle paper grain, dense glyph
/// lines, anti-aliased stroke edges, and ruling lines.
fn generate_scanned_text(width: u32, height: u32) -> PixelBuffer {
    let w = width as usize;
    let h = height as usize;
    let mut gray = vec![248u8; w * h];

    // Subtle paper grain in [245, 251] so background stays inside the near-white band.
    for y in 0..h {
        let row_off = y * w;
        for x in 0..w {
            let hash = ((x as u32).wrapping_mul(374_761_393)
                ^ (y as u32).wrapping_mul(668_265_263))
            .rotate_left(13);
            let delta = (hash % 7) as i16 - 3;
            gray[row_off + x] = (248 + delta).clamp(242, 253) as u8;
        }
    }

    let margin_x = (w / 14).max(16);
    let margin_y = (h / 18).max(16);

    // Header and footer rules.
    for &rule_y in &[margin_y + 18, h.saturating_sub(margin_y + 12)] {
        if rule_y + 2 < h {
            for y in rule_y..rule_y + 2 {
                for x in margin_x..w.saturating_sub(margin_x) {
                    gray[y * w + x] = 24;
                }
            }
        }
    }

    // Synthetic multi-line text blocks with crisp dark strokes and 1px anti-aliased shoulders.
    let line_step = 26usize;
    let glyph_step = 13usize;
    let mut y = margin_y + 34;
    let mut line_idx = 0usize;
    while y + 16 < h.saturating_sub(margin_y + 24) {
        if line_idx % 9 == 8 {
            y += 14;
            line_idx += 1;
            continue;
        }
        let mut x = margin_x;
        let line_end = w.saturating_sub(margin_x + ((line_idx * 47) % 140));
        let mut col = 0usize;
        while x + 10 < line_end {
            // Word spaces every 4..=8 glyphs.
            let seed = ((line_idx * 131 + col * 17) ^ (col * 53)) as u32;
            if seed.is_multiple_of(7) {
                x += glyph_step;
                col += 1;
                continue;
            }
            let kind = seed % 6;
            for dy in 0..12usize {
                for dx in 0..8usize {
                    let is_ink = match kind {
                        0 => dx == 1 || dx == 6 || dy == 1 || dy == 6,
                        1 => dx == 1 || dy == 1 || dy == 10 || (dx == 6 && dy > 5),
                        2 => dx == 3 || dx == 4 || dy == 1 || dy == 10,
                        3 => dx == 1 || dx == 6 || dy == 10 || (dy == 1 && dx < 5),
                        4 => dx == 1 || dy == 5 || (dx == 6 && dy >= 5) || (dy == 1 && dx <= 5),
                        _ => (dx == 1 && dy > 2) || (dx == 6 && dy > 2) || dy == 2 || dy == 6,
                    };
                    let px = x + dx;
                    let py = y + dy;
                    let idx = py * w + px;
                    if is_ink {
                        gray[idx] = 16 + ((seed as u8) & 7);
                    } else if (dx == 0 || dx == 7 || dy == 0 || dy == 11)
                        && seed.wrapping_add(dx as u32 + dy as u32).is_multiple_of(5)
                    {
                        gray[idx] = gray[idx].min(178);
                    }
                }
            }
            x += glyph_step;
            col += 1;
        }
        y += line_step;
        line_idx += 1;
    }

    PixelBuffer::new(gray, width, height, PixelFormat::Gray8).expect("valid Gray8 buffer")
}

/// Deterministic continuous-tone grayscale photograph (`Gray8`) with smooth shading, radial
/// lighting, architectural edges, and fine organic mid-tone texture.
fn generate_grayscale_photo(width: u32, height: u32) -> PixelBuffer {
    let w = width as usize;
    let h = height as usize;
    let mut gray = Vec::with_capacity(w * h);

    for y in 0..h {
        let fy = (y as f64) / (h as f64);
        for x in 0..w {
            let fx = (x as f64) / (w as f64);
            let dx = fx - 0.48;
            let dy = (fy - 0.42) * 1.15;
            let r2 = dx * dx + dy * dy;
            let vignette = 195.0 * (-2.6 * r2).exp();
            let horizon = 42.0 + 75.0 * (1.0 - fy) + 18.0 * (fx * 9.0 + fy * 4.0).sin();
            let ripples = 16.0 * ((fx * 37.0).sin() * (fy * 29.0).cos());
            let fine = 9.0 * ((fx * 113.0 + fy * 71.0).sin());
            let grain = ((((x as u32).wrapping_mul(1_664_525)
                ^ (y as u32).wrapping_mul(1_013_904_223))
                >> 24) as f64
                / 255.0
                - 0.5)
                * 10.0;
            let mut val = 0.55 * vignette + 0.45 * horizon + ripples + fine + grain;

            // Crisp sunlit architectural silhouettes in the lower band.
            if fy > 0.62 && ((fx * 12.0) as usize).is_multiple_of(2) && fy < 0.88 {
                val = val * 0.62 + 24.0 * (fx * 48.0).sin().abs();
            }
            gray.push(val.clamp(0.0, 255.0) as u8);
        }
    }

    PixelBuffer::new(gray, width, height, PixelFormat::Gray8).expect("valid Gray8 buffer")
}

/// Deterministic continuous-tone color scene (`Rgb8`) combining smooth sky gradients, rich chroma
/// transitions, textured foliage/water frequencies, and crisp edges.
fn generate_color_photo(width: u32, height: u32) -> PixelBuffer {
    let w = width as usize;
    let h = height as usize;
    let mut rgb = Vec::with_capacity(w * h * 3);

    for y in 0..h {
        let fy = (y as f64) / (h as f64);
        for x in 0..w {
            let fx = (x as f64) / (w as f64);
            let hash = ((x as u32).wrapping_mul(747_796_405)
                ^ (y as u32).wrapping_mul(2_891_336_453))
            .rotate_left(11);
            let grain = (((hash & 0xff) as f64) / 255.0 - 0.5) * 9.0;

            let wave_a = (fx * 23.0 + fy * 11.0).sin();
            let wave_b = (fx * 67.0).cos() * (fy * 53.0).sin();
            let sun_dx = fx - 0.72;
            let sun_dy = fy - 0.24;
            let sun_glow = 95.0 * (-18.0 * (sun_dx * sun_dx + sun_dy * sun_dy)).exp();

            let (mut r, mut g, mut b) = if fy < 0.52 {
                // Warm twilight sky gradient with soft cloud modulation.
                let cloud = 16.0 * (fx * 13.0 + (fy * 19.0).sin()).cos();
                (
                    68.0 + 135.0 * fy + sun_glow + cloud + grain,
                    92.0 + 95.0 * (1.0 - (fy - 0.35).abs()) + 0.7 * sun_glow + 0.6 * cloud + grain,
                    198.0 - 90.0 * fy + 0.3 * sun_glow + grain,
                )
            } else {
                // Textured emerald/ochre landscape with fine multi-frequency foliage and water.
                let water = fx > 0.54 && fy < 0.84;
                if water {
                    (
                        40.0 + 48.0 * fx + 18.0 * wave_b + grain,
                        96.0 + 62.0 * (1.0 - fy) + 22.0 * wave_a + grain,
                        138.0 + 70.0 * (fx - 0.5) + 24.0 * wave_b + grain,
                    )
                } else {
                    (
                        58.0 + 98.0 * fx + 24.0 * wave_a + 14.0 * wave_b + grain,
                        88.0 + 86.0 * (1.0 - fy * 0.4) + 28.0 * wave_b + grain,
                        42.0 + 55.0 * (fx * 7.0).sin().abs() + 14.0 * wave_a + grain,
                    )
                }
            };

            // Crisp architectural panels for sharp edge fidelity testing.
            if (0.14..0.34).contains(&fx) && (0.38..0.76).contains(&fy) {
                let grid = ((x / 18) + (y / 22)).is_multiple_of(2);
                if grid {
                    r = (r * 0.45 + 145.0).min(255.0);
                    g = (g * 0.45 + 95.0).min(255.0);
                    b = (b * 0.45 + 68.0).min(255.0);
                } else {
                    r *= 0.55;
                    g *= 0.62;
                    b = (b * 0.65 + 40.0).min(255.0);
                }
            }

            rgb.push(r.clamp(0.0, 255.0) as u8);
            rgb.push(g.clamp(0.0, 255.0) as u8);
            rgb.push(b.clamp(0.0, 255.0) as u8);
        }
    }

    PixelBuffer::new(rgb, width, height, PixelFormat::Rgb8).expect("valid Rgb8 buffer")
}

fn encode_png_baseline(view: ImageView<'_>) -> (Vec<u8>, f64, f64) {
    let packed = view.to_packed_bytes();
    let color_type = match view.format() {
        PixelFormat::Gray8 => ExtendedColorType::L8,
        PixelFormat::Rgb8 => ExtendedColorType::Rgb8,
        PixelFormat::Rgba8 => ExtendedColorType::Rgba8,
    };

    let t0 = Instant::now();
    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new(Cursor::new(&mut png_bytes));
    encoder
        .write_image(&packed, view.width(), view.height(), color_type)
        .expect("PNG encode should succeed");
    let encode_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let warmup = image::load_from_memory(&png_bytes).expect("PNG decode should succeed");
    std::hint::black_box(warmup);
    let mut samples = Vec::with_capacity(DECODE_ITERS);
    for _ in 0..DECODE_ITERS {
        let td = Instant::now();
        let decoded = image::load_from_memory(&png_bytes).expect("PNG decode should succeed");
        std::hint::black_box(decoded);
        samples.push(td.elapsed().as_secs_f64() * 1000.0);
    }
    let decode_ms = median(&mut samples);

    (png_bytes, encode_ms, decode_ms)
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn measure_decode_ms(format: OutputFormat, bytes: &[u8]) -> f64 {
    let decode_once = || match format {
        OutputFormat::Avif => AvifBackend
            .decode(bytes)
            .expect("AVIF decode should succeed"),
        OutputFormat::Webp => WebpBackend
            .decode(bytes)
            .expect("WebP decode should succeed"),
    };
    std::hint::black_box(decode_once());
    let mut samples = Vec::with_capacity(DECODE_ITERS);
    for _ in 0..DECODE_ITERS {
        let t0 = Instant::now();
        std::hint::black_box(decode_once());
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    median(&mut samples)
}

fn run_mode_row(
    label: &str,
    view: ImageView<'_>,
    opts: &OptimizeOptions,
    png_bytes: usize,
) -> ModeBenchRow {
    let t0 = Instant::now();
    let res = optimize_pixels(view, opts).expect("optimize_pixels should succeed");
    let encode_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let decode_ms = measure_decode_ms(res.format, &res.bytes);

    let output_detail = match (res.format, res.palette_bits, res.quality) {
        (OutputFormat::Webp, Some(bits), _) => format!("webp-ll ({bits}-bit)"),
        (OutputFormat::Webp, None, Some(q)) => format!("webp (q={q})"),
        (OutputFormat::Avif, _, Some(q)) => {
            let tiles = match opts.tile_grid {
                Some((0, 0)) => "1x1",
                Some((1, 1)) => "2x2",
                Some(_) => "tiled",
                None => "auto",
            };
            format!("avif {tiles} (q={q})")
        }
        (fmt, _, _) => fmt.extension().to_owned(),
    };

    let savings_vs_png_pct = (1.0 - (res.bytes.len() as f64) / (png_bytes as f64)) * 100.0;
    ModeBenchRow {
        mode: label.to_owned(),
        output_detail,
        bytes: res.bytes.len(),
        savings_vs_png_pct,
        encode_ms,
        decode_ms,
        probes_used: res.probes_used,
        ssimulacra2: res.ssimulacra2.unwrap_or(0.0),
        met_target: res.met_target,
    }
}

fn benchmark_image(name: &str, view: ImageView<'_>) -> ImageBenchSection {
    let stats = classify_image(view);
    let (png_bytes, png_enc_ms, png_dec_ms) = encode_png_baseline(view);
    let png_len = png_bytes.len();

    let rows = vec![
        run_mode_row(
            "oxiimg Auto (Balanced)",
            view,
            &OptimizeOptions {
                mode: EncodeMode::Auto,
                target_ssimulacra2: Some(TARGET_SSIM2),
                speed_preset: SpeedPreset::Balanced,
                ..Default::default()
            },
            png_len,
        ),
        run_mode_row(
            "oxiimg Avif 2x2 (Balanced, s6, tune=iq)",
            view,
            &OptimizeOptions {
                mode: EncodeMode::Avif,
                target_ssimulacra2: Some(TARGET_SSIM2),
                speed_preset: SpeedPreset::Balanced,
                tile_grid: Some((1, 1)),
                tune: Some(AvifTune::Iq),
                ..Default::default()
            },
            png_len,
        ),
        run_mode_row(
            "Avif 1x1 baseline (single-tile, s6, tune=iq)",
            view,
            &OptimizeOptions {
                mode: EncodeMode::Avif,
                target_ssimulacra2: Some(TARGET_SSIM2),
                speed_preset: SpeedPreset::Balanced,
                tile_grid: Some((0, 0)),
                tune: Some(AvifTune::Iq),
                ..Default::default()
            },
            png_len,
        ),
        run_mode_row(
            "WebP lossy (sharp_yuv, m4)",
            view,
            &OptimizeOptions {
                mode: EncodeMode::WebpLossy,
                target_ssimulacra2: Some(TARGET_SSIM2),
                speed_preset: SpeedPreset::Balanced,
                ..Default::default()
            },
            png_len,
        ),
        ModeBenchRow {
            mode: "PNG lossless".to_owned(),
            output_detail: "png".to_owned(),
            bytes: png_len,
            savings_vs_png_pct: 0.0,
            encode_ms: png_enc_ms,
            decode_ms: png_dec_ms,
            probes_used: 1,
            ssimulacra2: 100.0,
            met_target: true,
        },
    ];

    ImageBenchSection {
        name: name.to_owned(),
        width: view.width(),
        height: view.height(),
        pixel_format: view.format(),
        content_class: stats.class,
        png_bytes: png_len,
        rows,
    }
}

fn benchmark_fast_wire(name: &str, view: ImageView<'_>) -> FastWireSection {
    let (png_bytes, _, _) = encode_png_baseline(view);
    let png_len = png_bytes.len();
    let prepared = Ssimulacra2Scorer::prepare(view).expect("prepare should succeed");

    let mut rows = vec![
        run_mode_row(
            "FastWire AVIF 2x2 (s8, target 80.5)",
            view,
            &OptimizeOptions {
                mode: EncodeMode::Avif,
                target_ssimulacra2: Some(TARGET_SSIM2),
                speed_preset: SpeedPreset::FastWire,
                tile_grid: Some((1, 1)),
                tune: Some(AvifTune::Iq),
                ..Default::default()
            },
            png_len,
        ),
        run_mode_row(
            "FastWire WebP (sharp_yuv m2, target 80.5)",
            view,
            &OptimizeOptions {
                mode: EncodeMode::WebpLossy,
                target_ssimulacra2: Some(TARGET_SSIM2),
                speed_preset: SpeedPreset::FastWire,
                ..Default::default()
            },
            png_len,
        ),
    ];

    // Also report 1-probe fixed-quality FastWire encode time (without search/scoring overhead).
    for (label, mode, fixed_q) in [
        ("FastWire AVIF 2x2 (s8, fixed q=65)", EncodeMode::Avif, 65u8),
        (
            "FastWire WebP (sharp_yuv m2, fixed q=78)",
            EncodeMode::WebpLossy,
            78u8,
        ),
    ] {
        let opts = OptimizeOptions {
            mode,
            target_ssimulacra2: None,
            fixed_quality: Some(fixed_q),
            speed_preset: SpeedPreset::FastWire,
            tile_grid: Some((1, 1)),
            tune: Some(AvifTune::Iq),
            ..Default::default()
        };
        let t0 = Instant::now();
        let res = optimize_pixels(view, &opts).expect("FastWire fixed-q encode should succeed");
        let encode_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let decode_ms = measure_decode_ms(res.format, &res.bytes);
        let decoded = match res.format {
            OutputFormat::Avif => AvifBackend.decode(&res.bytes).unwrap(),
            OutputFormat::Webp => WebpBackend.decode(&res.bytes).unwrap(),
        };
        let score = prepared.score_distorted(decoded.as_view()).unwrap();
        let detail = match res.format {
            OutputFormat::Avif => format!("avif 2x2 (q={fixed_q})"),
            OutputFormat::Webp => format!("webp (q={fixed_q})"),
        };
        rows.push(ModeBenchRow {
            mode: label.to_owned(),
            output_detail: detail,
            bytes: res.bytes.len(),
            savings_vs_png_pct: (1.0 - (res.bytes.len() as f64) / (png_len as f64)) * 100.0,
            encode_ms,
            decode_ms,
            probes_used: 1,
            ssimulacra2: score,
            met_target: score >= TARGET_SSIM2,
        });
    }

    FastWireSection {
        name: name.to_owned(),
        width: view.width(),
        height: view.height(),
        png_bytes: png_len,
        rows,
    }
}

fn oracle_ssimulacra2(reference: ImageView<'_>, distorted: ImageView<'_>) -> f64 {
    const INV_255: f32 = 1.0 / 255.0;
    let to_rgb = |view: ImageView<'_>| -> Rgb {
        let mut data = Vec::with_capacity((view.width() as usize) * (view.height() as usize));
        match view.format() {
            PixelFormat::Gray8 => {
                for y in 0..view.height() {
                    for &g in view.row(y) {
                        let v = f32::from(g) * INV_255;
                        data.push([v, v, v]);
                    }
                }
            }
            PixelFormat::Rgb8 => {
                for y in 0..view.height() {
                    for px in view.row(y).as_chunks::<3>().0 {
                        data.push([
                            f32::from(px[0]) * INV_255,
                            f32::from(px[1]) * INV_255,
                            f32::from(px[2]) * INV_255,
                        ]);
                    }
                }
            }
            PixelFormat::Rgba8 => {
                for y in 0..view.height() {
                    for px in view.row(y).as_chunks::<4>().0 {
                        let a = f32::from(px[3]) * INV_255;
                        let inv_a = 1.0 - a;
                        data.push([
                            (f32::from(px[0]) * INV_255) * a + inv_a,
                            (f32::from(px[1]) * INV_255) * a + inv_a,
                            (f32::from(px[2]) * INV_255) * a + inv_a,
                        ]);
                    }
                }
            }
        }
        Rgb::new(
            data,
            view.width() as usize,
            view.height() as usize,
            TransferCharacteristic::SRGB,
            ColorPrimaries::BT709,
        )
        .expect("oracle Rgb frame should be valid")
    };
    compute_frame_ssimulacra2(to_rgb(reference), to_rgb(distorted))
        .expect("oracle ssimulacra2 should succeed")
}

fn benchmark_scorers(name: &str, view: ImageView<'_>) -> ScorerMicrobenchSection {
    let probe_qualities = [45u8, 60u8, 72u8, 82u8];
    let distorted_frames: Vec<PixelBuffer> = probe_qualities
        .iter()
        .map(|&q| {
            let avif = AvifBackend
                .encode(
                    view,
                    &AvifParams {
                        quality: q,
                        speed: 8,
                        tile_grid: Some((1, 1)),
                        chroma: YuvFormat::Yuv420,
                        tune: Some(AvifTune::Iq),
                        ..Default::default()
                    },
                )
                .expect("probe AVIF encode should succeed");
            AvifBackend
                .decode(&avif)
                .expect("probe AVIF decode should succeed")
        })
        .collect();

    let probes = distorted_frames.len();

    // 1. ssimulacra2 0.5.1 oracle (4 full single-shot evaluations).
    let t_oracle = Instant::now();
    let oracle_scores: Vec<f64> = distorted_frames
        .iter()
        .map(|d| oracle_ssimulacra2(view, d.as_view()))
        .collect();
    let oracle_ms = t_oracle.elapsed().as_secs_f64() * 1000.0;

    // Warm up allocator and SIMD paths once before median-of-3 fast-ssim2 timings.
    let scorer = Ssimulacra2Scorer;
    let _ = scorer.score(view, distorted_frames[0].as_view()).unwrap();

    // 2. fast-ssim2 0.9.1 single-shot (4 full evaluations, median of 3 rounds).
    let mut single_samples = Vec::with_capacity(3);
    let mut single_scores = Vec::new();
    for _ in 0..3 {
        let t_single = Instant::now();
        single_scores = distorted_frames
            .iter()
            .map(|d| scorer.score(view, d.as_view()).unwrap())
            .collect();
        single_samples.push(t_single.elapsed().as_secs_f64() * 1000.0);
    }
    let single_ms = median(&mut single_samples);

    // 3. fast-ssim2 0.9.1 prepared-reference reuse (1 prepare + 4 compare calls, median of 3 rounds).
    let mut prepared_samples = Vec::with_capacity(3);
    let mut prepared_scores = Vec::new();
    for _ in 0..3 {
        let t_prepared = Instant::now();
        let prepared = Ssimulacra2Scorer::prepare(view).unwrap();
        prepared_scores = distorted_frames
            .iter()
            .map(|d| prepared.score_distorted(d.as_view()).unwrap())
            .collect();
        prepared_samples.push(t_prepared.elapsed().as_secs_f64() * 1000.0);
    }
    let prepared_ms = median(&mut prepared_samples);

    let max_delta = |a: &[f64], b: &[f64]| -> f64 {
        a.iter()
            .zip(b.iter())
            .map(|(x, y)| (x - y).abs())
            .fold(0.0_f64, f64::max)
    };

    let single_delta = max_delta(&single_scores, &oracle_scores);
    let prepared_delta = max_delta(&prepared_scores, &oracle_scores);
    let prepared_vs_single_max_delta = max_delta(&prepared_scores, &single_scores);

    let rows = vec![
        ScorerBenchRow {
            scorer: "ssimulacra2 0.5.1 (oracle, 4x full)".to_owned(),
            total_ms: oracle_ms,
            per_probe_ms: oracle_ms / (probes as f64),
            speedup_vs_oracle: 1.0,
            max_delta_vs_oracle: 0.0,
        },
        ScorerBenchRow {
            scorer: "fast-ssim2 0.9.1 (single-shot, 4x full)".to_owned(),
            total_ms: single_ms,
            per_probe_ms: single_ms / (probes as f64),
            speedup_vs_oracle: oracle_ms / single_ms,
            max_delta_vs_oracle: single_delta,
        },
        ScorerBenchRow {
            scorer: "fast-ssim2 0.9.1 (prepared ref, 1 prep + 4 compare)".to_owned(),
            total_ms: prepared_ms,
            per_probe_ms: prepared_ms / (probes as f64),
            speedup_vs_oracle: oracle_ms / prepared_ms,
            max_delta_vs_oracle: prepared_delta,
        },
    ];

    ScorerMicrobenchSection {
        image: name.to_owned(),
        width: view.width(),
        height: view.height(),
        probes,
        rows,
        prepared_vs_single_max_delta,
    }
}

fn print_markdown(report: &BenchReport) {
    let cpu = report
        .environment
        .cpu_model
        .as_deref()
        .unwrap_or("unknown CPU");
    println!("# oxiimg Reproducible Benchmark Suite\n");
    println!(
        "- Environment: `{} {}`, `{} logical CPUs`, `{}`",
        report.environment.os, report.environment.arch, report.environment.logical_cpus, cpu
    );
    println!(
        "- Target SSIMULACRA2: `{:.1}` (scale `{:.2}`)\n",
        report.target_ssimulacra2, report.scale
    );

    for img in &report.images {
        println!(
            "## `{}` ({}x{}, `{:?}`, class `{:?}`, PNG baseline `{}` bytes)\n",
            img.name, img.width, img.height, img.pixel_format, img.content_class, img.png_bytes
        );
        print_mode_table(&img.rows);
        println!();
    }

    println!(
        "## FastWire (`{}`, {}x{}, decoded 8-bit RGB8 buffer, PNG baseline `{}` bytes)\n",
        report.fast_wire.name,
        report.fast_wire.width,
        report.fast_wire.height,
        report.fast_wire.png_bytes
    );
    print_mode_table(&report.fast_wire.rows);
    println!();

    let s = &report.scorer_microbench;
    println!(
        "## Scorer Microbenchmark (`{}`, {}x{} RGB8, {}-probe search simulation)\n",
        s.image, s.width, s.height, s.probes
    );
    println!(
        "| Scorer | Total ms (4 probes) | Avg ms/probe | Speedup vs oracle | Max delta vs oracle |"
    );
    println!("| --- | ---: | ---: | ---: | ---: |");
    for row in &s.rows {
        println!(
            "| {} | {:.1} | {:.1} | {:.2}x | {:.6} |",
            row.scorer,
            row.total_ms,
            row.per_probe_ms,
            row.speedup_vs_oracle,
            row.max_delta_vs_oracle
        );
    }
    println!(
        "\nPrepared-reference vs single-shot max delta: `{:.6}`.",
        s.prepared_vs_single_max_delta
    );
}

fn print_mode_table(rows: &[ModeBenchRow]) {
    println!(
        "| Mode | Output | Bytes | Savings vs PNG | Encode ms | Decode ms | Probes | SSIMULACRA2 |"
    );
    println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
    for r in rows {
        println!(
            "| {} | {} | {} | {:+.1}% | {:.1} | {:.1} | {} | {:.2} |",
            r.mode,
            r.output_detail,
            r.bytes,
            r.savings_vs_png_pct,
            r.encode_ms,
            r.decode_ms,
            r.probes_used,
            r.ssimulacra2
        );
    }
}
