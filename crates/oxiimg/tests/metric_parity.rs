#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use oxiimg::{
    AvifBackend, AvifCodec, AvifParams, EncodeMode, ImageView, OptimizeOptions, OxiimgError,
    PerceptualScorer, PixelBuffer, PixelFormat, PreparedReference, Ssimulacra2Scorer, WebpBackend,
    WebpCodec, WebpLosslessParams, WebpLossyParams, YuvFormat, encode_dual,
    optimize_pixels_with_backends, quantize_luma_palette,
};
use ssimulacra2::{ColorPrimaries, Rgb, TransferCharacteristic, compute_frame_ssimulacra2};

/// Golden oracle backed by `ssimulacra2 0.5.1` using the same deterministic white-canvas alpha
/// compositing contract as `Ssimulacra2Scorer`.
fn oracle_ssimulacra2(reference: ImageView<'_>, distorted: ImageView<'_>) -> f64 {
    let ref_rgb = view_to_oracle_rgb(reference);
    let dist_rgb = view_to_oracle_rgb(distorted);
    compute_frame_ssimulacra2(ref_rgb, dist_rgb).expect("oracle ssimulacra2 should succeed")
}

fn view_to_oracle_rgb(view: ImageView<'_>) -> Rgb {
    const INV_255: f32 = 1.0 / 255.0;
    let width = view.width() as usize;
    let height = view.height() as usize;
    let mut data = Vec::with_capacity(width * height);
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
        width,
        height,
        TransferCharacteristic::SRGB,
        ColorPrimaries::BT709,
    )
    .expect("oracle Rgb frame should be valid")
}

fn synthetic_scanned_text(width: u32, height: u32) -> PixelBuffer {
    let mut gray = vec![248u8; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            let grain = (((x.wrapping_mul(17) ^ y.wrapping_mul(31)) & 3) as u8).saturating_sub(1);
            gray[(y * width + x) as usize] = 248u8.saturating_sub(grain);
        }
    }
    for row_band in (12..height.saturating_sub(12)).step_by(20) {
        for glyph_x in (12..width.saturating_sub(18)).step_by(12) {
            for dy in 0..10u32 {
                for dx in 0..7u32 {
                    let stroke = dx == 0
                        || dx == 6
                        || dy == 0
                        || dy == 5
                        || (dy == 9 && (glyph_x / 12) % 2 == 0);
                    let px = glyph_x + dx;
                    let py = row_band + dy;
                    if px < width && py < height {
                        let idx = (py * width + px) as usize;
                        if stroke {
                            gray[idx] = 16;
                        } else if dx == 1 || dy == 1 {
                            gray[idx] = 165;
                        }
                    }
                }
            }
        }
    }
    PixelBuffer::new(gray, width, height, PixelFormat::Gray8).unwrap()
}

fn synthetic_color_photo(width: u32, height: u32) -> PixelBuffer {
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let fx = f64::from(x) / f64::from(width.max(1));
            let fy = f64::from(y) / f64::from(height.max(1));
            let wave = (fx * 19.0).sin() * (fy * 15.0).cos();
            let detail = (((x.wrapping_mul(29) ^ y.wrapping_mul(53)) % 19) as f64) - 9.0;
            let r = (35.0 + 185.0 * fx + 20.0 * wave + detail).clamp(0.0, 255.0) as u8;
            let g =
                (25.0 + 170.0 * fy + 25.0 * (fx * 11.0 + fy * 7.0).sin()).clamp(0.0, 255.0) as u8;
            let b = (210.0 - 140.0 * fx + 35.0 * (fy * 13.0).cos()).clamp(0.0, 255.0) as u8;
            rgb.extend_from_slice(&[r, g, b]);
        }
    }
    PixelBuffer::new(rgb, width, height, PixelFormat::Rgb8).unwrap()
}

fn synthetic_translucent_rgba(width: u32, height: u32) -> PixelBuffer {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let fx = f64::from(x) / f64::from(width.max(1));
            let fy = f64::from(y) / f64::from(height.max(1));
            let r = (40.0 + 190.0 * fx).clamp(0.0, 255.0) as u8;
            let g = (30.0 + 180.0 * fy).clamp(0.0, 255.0) as u8;
            let b = (200.0 - 120.0 * (fx * fy)).clamp(0.0, 255.0) as u8;
            let a = match (x / 20 + y / 20) % 5 {
                0 => 0u8,
                1 => 64u8,
                2 => 128u8,
                3 => 192u8,
                _ => 255u8,
            };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    PixelBuffer::new(rgba, width, height, PixelFormat::Rgba8).unwrap()
}

fn build_strided_copy(
    packed: ImageView<'_>,
    pad_bytes: usize,
    extra_tail: usize,
) -> (Vec<u8>, usize) {
    let row_bytes = (packed.width() as usize) * packed.format().bytes_per_pixel();
    let stride = row_bytes + pad_bytes;
    let total = stride * ((packed.height() as usize) - 1) + row_bytes + extra_tail;
    let mut buf = vec![0xABu8; total];
    for y in 0..packed.height() {
        let start = (y as usize) * stride;
        buf[start..start + row_bytes].copy_from_slice(packed.row(y));
    }
    (buf, stride)
}

#[test]
fn fast_ssim2_matches_oracle_across_gray_rgb_padded_and_rgba() {
    let scorer = Ssimulacra2Scorer;

    // 1. Gray8 scanned text distorted by palette WebP and AVIF Yuv400.
    let gray = synthetic_scanned_text(192, 192);
    let gray_view = gray.as_view();
    let gray_prep = Ssimulacra2Scorer::prepare(gray_view).unwrap();
    assert_eq!(gray_prep.width(), 192);
    assert_eq!(gray_prep.height(), 192);
    assert!((scorer.score(gray_view, gray_view).unwrap() - 100.0).abs() < 1e-9);
    assert!((gray_prep.score_distorted(gray_view).unwrap() - 100.0).abs() < 1e-9);

    let quantized = quantize_luma_palette(gray_view, 2).unwrap();
    let webp_ll = WebpBackend
        .encode_lossless(quantized.as_view(), &WebpLosslessParams::default())
        .unwrap();
    let gray_webp_dec = WebpBackend.decode(&webp_ll).unwrap();
    let avif_gray = AvifBackend
        .encode(
            gray_view,
            &AvifParams {
                quality: 55,
                chroma: YuvFormat::Yuv400,
                ..Default::default()
            },
        )
        .unwrap();
    let gray_avif_dec = AvifBackend.decode(&avif_gray).unwrap();

    for (label, dist) in [
        ("gray8-palette-webp", gray_webp_dec.as_view()),
        ("gray8-avif", gray_avif_dec.as_view()),
    ] {
        let single = scorer.score(gray_view, dist).unwrap();
        let cached = gray_prep.score_distorted(dist).unwrap();
        let dyn_cached = scorer
            .prepare_reference(gray_view)
            .unwrap()
            .score_distorted(dist)
            .unwrap();
        let oracle = oracle_ssimulacra2(gray_view, dist);
        let delta = (single - oracle).abs();
        assert_eq!(single, cached, "{label}: single vs prepared mismatch");
        assert_eq!(
            single, dyn_cached,
            "{label}: single vs dyn prepared mismatch"
        );
        assert!(
            delta < 0.25,
            "{label}: fast-ssim2 {single:.4} vs oracle {oracle:.4} (delta {delta:.4} >= 0.25)"
        );
    }

    // 2. Rgb8 color photo: tightly packed, pixel-aligned padded stride (zero-copy), and
    // arbitrary byte-aligned padded stride (minimal last row and extra tail).
    let rgb = synthetic_color_photo(192, 160);
    let rgb_view = rgb.as_view();
    let (padded_aligned_buf, aligned_stride) = build_strided_copy(rgb_view, 18, 0);
    let (padded_min_buf, stride) = build_strided_copy(rgb_view, 19, 0);
    let (padded_tail_buf, _) = build_strided_copy(rgb_view, 19, 37);
    let padded_aligned_view = ImageView::new(
        &padded_aligned_buf,
        192,
        160,
        aligned_stride,
        PixelFormat::Rgb8,
    )
    .unwrap();
    let padded_min_view =
        ImageView::new(&padded_min_buf, 192, 160, stride, PixelFormat::Rgb8).unwrap();
    let padded_tail_view =
        ImageView::new(&padded_tail_buf, 192, 160, stride, PixelFormat::Rgb8).unwrap();

    let avif_rgb = AvifBackend
        .encode(
            rgb_view,
            &AvifParams {
                quality: 58,
                chroma: YuvFormat::Yuv420,
                ..Default::default()
            },
        )
        .unwrap();
    let rgb_avif_dec = AvifBackend.decode(&avif_rgb).unwrap();
    let webp_rgb = WebpBackend
        .encode_lossy(
            rgb_view,
            &WebpLossyParams {
                quality: 72.0,
                ..Default::default()
            },
        )
        .unwrap();
    let rgb_webp_dec = WebpBackend.decode(&webp_rgb).unwrap();

    let rgb_prep_packed = Ssimulacra2Scorer::prepare(rgb_view).unwrap();
    let rgb_prep_aligned = Ssimulacra2Scorer::prepare(padded_aligned_view).unwrap();
    let rgb_prep_padded = Ssimulacra2Scorer::prepare(padded_min_view).unwrap();

    for (label, dist) in [
        ("rgb8-avif", rgb_avif_dec.as_view()),
        ("rgb8-webp", rgb_webp_dec.as_view()),
    ] {
        let (dist_aligned_buf, dist_aligned_stride) = build_strided_copy(dist, 18, 0);
        let dist_aligned = ImageView::new(
            &dist_aligned_buf,
            192,
            160,
            dist_aligned_stride,
            dist.format(),
        )
        .unwrap();
        let (dist_padded_buf, dist_stride) = build_strided_copy(dist, 23, 0);
        let dist_padded =
            ImageView::new(&dist_padded_buf, 192, 160, dist_stride, dist.format()).unwrap();

        let single_packed = scorer.score(rgb_view, dist).unwrap();
        let single_aligned = scorer.score(padded_aligned_view, dist_aligned).unwrap();
        let single_padded_min = scorer.score(padded_min_view, dist_padded).unwrap();
        let single_padded_tail = scorer.score(padded_tail_view, dist_padded).unwrap();
        let cached_packed = rgb_prep_packed.score_distorted(dist).unwrap();
        let cached_aligned = rgb_prep_aligned.score_distorted(dist_aligned).unwrap();
        let cached_padded = rgb_prep_padded.score_distorted(dist_padded).unwrap();
        let oracle = oracle_ssimulacra2(rgb_view, dist);
        let delta = (single_packed - oracle).abs();

        assert_eq!(
            single_packed, single_aligned,
            "{label}: zero-copy padded stride changed score"
        );
        assert_eq!(
            single_packed, single_padded_min,
            "{label}: padded min stride changed score"
        );
        assert_eq!(
            single_packed, single_padded_tail,
            "{label}: padded tail stride changed score"
        );
        assert_eq!(
            single_packed, cached_packed,
            "{label}: packed cached mismatch"
        );
        assert_eq!(
            single_packed, cached_aligned,
            "{label}: zero-copy padded cached mismatch"
        );
        assert_eq!(
            single_packed, cached_padded,
            "{label}: padded cached mismatch"
        );
        assert!(
            delta < 0.25,
            "{label}: fast-ssim2 {single_packed:.4} vs oracle {oracle:.4} (delta {delta:.4} >= 0.25)"
        );
    }

    // 3. Rgba8 translucent alpha composited over opaque white.
    let rgba = synthetic_translucent_rgba(160, 160);
    let rgba_view = rgba.as_view();
    let rgba_prep = Ssimulacra2Scorer::prepare(rgba_view).unwrap();
    assert!((scorer.score(rgba_view, rgba_view).unwrap() - 100.0).abs() < 1e-9);

    let avif_rgba = AvifBackend
        .encode(
            rgba_view,
            &AvifParams {
                quality: 60,
                quality_alpha: 70,
                chroma: YuvFormat::Yuv420,
                ..Default::default()
            },
        )
        .unwrap();
    let rgba_avif_dec = AvifBackend.decode(&avif_rgba).unwrap();
    let webp_rgba = WebpBackend
        .encode_lossy(
            rgba_view,
            &WebpLossyParams {
                quality: 72.0,
                alpha_quality: 75,
                ..Default::default()
            },
        )
        .unwrap();
    let rgba_webp_dec = WebpBackend.decode(&webp_rgba).unwrap();

    for (label, dist) in [
        ("rgba8-avif", rgba_avif_dec.as_view()),
        ("rgba8-webp", rgba_webp_dec.as_view()),
    ] {
        let single = scorer.score(rgba_view, dist).unwrap();
        let cached = rgba_prep.score_distorted(dist).unwrap();
        let oracle = oracle_ssimulacra2(rgba_view, dist);
        let delta = (single - oracle).abs();
        assert_eq!(single, cached, "{label}: single vs prepared mismatch");
        assert!(
            delta < 0.25,
            "{label}: fast-ssim2 {single:.4} vs oracle {oracle:.4} (delta {delta:.4} >= 0.25)"
        );
    }
}

#[test]
fn scorer_validates_minimum_dimensions_and_mismatches() {
    let scorer = Ssimulacra2Scorer;
    let tiny = PixelBuffer::new(vec![128u8; 7 * 8], 7, 8, PixelFormat::Gray8).unwrap();
    let ok = PixelBuffer::new(vec![128u8; 16 * 16], 16, 16, PixelFormat::Gray8).unwrap();
    let other = PixelBuffer::new(vec![128u8; 16 * 24], 16, 24, PixelFormat::Gray8).unwrap();

    assert!(matches!(
        scorer.score(tiny.as_view(), tiny.as_view()),
        Err(OxiimgError::Metric(_))
    ));
    assert!(matches!(
        Ssimulacra2Scorer::prepare(tiny.as_view()),
        Err(OxiimgError::Metric(_))
    ));
    assert!(matches!(
        scorer.prepare_reference(tiny.as_view()),
        Err(OxiimgError::Metric(_))
    ));
    assert!(matches!(
        scorer.score(ok.as_view(), other.as_view()),
        Err(OxiimgError::Metric(_))
    ));
    let prepared = Ssimulacra2Scorer::prepare(ok.as_view()).unwrap();
    assert!(matches!(
        prepared.score_distorted(other.as_view()),
        Err(OxiimgError::Metric(_))
    ));
}

struct DefaultFallbackScorer {
    calls: Arc<AtomicUsize>,
}

impl PerceptualScorer for DefaultFallbackScorer {
    fn score(
        &self,
        reference: ImageView<'_>,
        distorted: ImageView<'_>,
    ) -> Result<f64, OxiimgError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ssimulacra2Scorer.score(reference, distorted)
    }
}

struct CountingPreparedScorer {
    prepare_calls: Arc<AtomicUsize>,
    distorted_calls: Arc<AtomicUsize>,
}

struct CountingPreparedRef {
    inner: oxiimg::PreparedSsimulacra2Reference,
    distorted_calls: Arc<AtomicUsize>,
}

impl PreparedReference for CountingPreparedRef {
    fn score_distorted(&self, distorted: ImageView<'_>) -> Result<f64, OxiimgError> {
        self.distorted_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.score_distorted(distorted)
    }
}

impl PerceptualScorer for CountingPreparedScorer {
    fn score(
        &self,
        reference: ImageView<'_>,
        distorted: ImageView<'_>,
    ) -> Result<f64, OxiimgError> {
        Ssimulacra2Scorer.score(reference, distorted)
    }

    fn prepare_reference<'a>(
        &'a self,
        reference: ImageView<'a>,
    ) -> Result<Box<dyn PreparedReference + 'a>, OxiimgError> {
        self.prepare_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(CountingPreparedRef {
            inner: Ssimulacra2Scorer::prepare(reference)?,
            distorted_calls: Arc::clone(&self.distorted_calls),
        }))
    }
}

#[test]
fn pipeline_reuses_prepared_reference_once_per_image_and_supports_custom_fallback() {
    let photo = synthetic_color_photo(128, 96);

    // Custom scorer relying purely on default `prepare_reference` fallback still works end-to-end.
    let fallback_calls = Arc::new(AtomicUsize::new(0));
    let fallback_scorer = DefaultFallbackScorer {
        calls: Arc::clone(&fallback_calls),
    };
    let res = optimize_pixels_with_backends(
        photo.as_view(),
        &OptimizeOptions {
            mode: EncodeMode::WebpLossy,
            target_ssimulacra2: Some(80.5),
            max_probes: 4,
            ..Default::default()
        },
        &AvifBackend,
        &WebpBackend,
        &fallback_scorer,
    )
    .unwrap();
    assert!(res.probes_used >= 2);
    assert_eq!(fallback_calls.load(Ordering::SeqCst), res.probes_used);

    // Counting scorer verifies `prepare_reference` is called ONCE across multi-probe AVIF search.
    let avif_prep = Arc::new(AtomicUsize::new(0));
    let avif_dist = Arc::new(AtomicUsize::new(0));
    let counting = CountingPreparedScorer {
        prepare_calls: Arc::clone(&avif_prep),
        distorted_calls: Arc::clone(&avif_dist),
    };
    let avif_res = optimize_pixels_with_backends(
        photo.as_view(),
        &OptimizeOptions {
            mode: EncodeMode::Avif,
            target_ssimulacra2: Some(80.5),
            max_probes: 4,
            ..Default::default()
        },
        &AvifBackend,
        &WebpBackend,
        &counting,
    )
    .unwrap();
    assert_eq!(avif_prep.load(Ordering::SeqCst), 1);
    assert_eq!(avif_dist.load(Ordering::SeqCst), avif_res.probes_used);

    // Counting scorer verifies `Auto` near-bilevel fallback to AVIF still prepares ONCE total.
    let scan = synthetic_scanned_text(128, 128);
    let auto_prep = Arc::new(AtomicUsize::new(0));
    let auto_dist = Arc::new(AtomicUsize::new(0));
    let counting_auto = CountingPreparedScorer {
        prepare_calls: Arc::clone(&auto_prep),
        distorted_calls: Arc::clone(&auto_dist),
    };
    let auto_res = optimize_pixels_with_backends(
        scan.as_view(),
        &OptimizeOptions {
            mode: EncodeMode::Auto,
            target_ssimulacra2: Some(98.5),
            max_probes: 4,
            ..Default::default()
        },
        &AvifBackend,
        &WebpBackend,
        &counting_auto,
    )
    .unwrap();
    assert_eq!(auto_prep.load(Ordering::SeqCst), 1);
    assert!(auto_dist.load(Ordering::SeqCst) >= auto_res.probes_used);

    // Dual encoding executes both lanes concurrently sharing one prepared reference.
    let dual = encode_dual(photo.as_view(), &oxiimg::DualEncodeOptions::default()).unwrap();
    assert!(dual.avif.ssimulacra2.is_some());
    assert!(dual.webp.ssimulacra2.is_some());
}
