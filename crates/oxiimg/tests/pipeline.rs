use std::collections::BTreeSet;
use std::io::Cursor;

use image::ImageFormat;
use oxiimg::{
    ContentClass, DualEncodeOptions, EncodeMode, MetadataPolicy, OptimizeOptions, OutputFormat,
    OxiimgError, PixelBuffer, PixelFormat, PreviewOptions, SearchConfig, SpeedPreset, WebpBackend,
    WebpCodec, WebpLossyParams, WebpMetadata, classify_image, decode_to_rgb8, decode_to_rgba8,
    encode_dual, extract_webp_metadata, generate_preview, mux_webp_metadata, optimize_bytes,
    optimize_pixels, search_quality,
};

/// Generates a synthetic scanned text / line-art page (256x256 grayscale) dominated by crisp
/// dark strokes on near-white paper with subtle anti-aliased edges.
fn synthetic_scanned_text(width: u32, height: u32) -> PixelBuffer {
    let mut gray = vec![248u8; (width * height) as usize];
    for row_band in (16..height.saturating_sub(16)).step_by(24) {
        for glyph_x in (16..width.saturating_sub(24)).step_by(14) {
            // Draw crisp block-letter glyphs with slight scan contrast (ink=22, paper=248).
            for dy in 0..10 {
                for dx in 0..8 {
                    let stroke = dx == 0
                        || dx == 7
                        || dy == 0
                        || (dy == 5 && dx < 6)
                        || ((glyph_x + dy) % 7 == 0 && dx == 4);
                    if stroke {
                        let x = glyph_x + dx;
                        let y = row_band + dy;
                        if x < width && y < height {
                            gray[(y * width + x) as usize] = 22;
                        }
                    }
                }
            }
        }
    }
    PixelBuffer::new(gray, width, height, PixelFormat::Gray8).unwrap()
}

/// Generates a synthetic continuous-tone color photographic gradient + texture (256x256 RGB8).
fn synthetic_color_photo(width: u32, height: u32) -> PixelBuffer {
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            let fx = (x as f64) / (width as f64);
            let fy = (y as f64) / (height as f64);
            let wave = ((fx * 18.0).sin() * (fy * 14.0).cos() * 24.0) as i32;
            let r = ((fx * 210.0) as i32 + 20 + wave).clamp(0, 255) as u8;
            let g = ((fy * 190.0) as i32 + 30 - wave / 2).clamp(0, 255) as u8;
            let b = (((1.0 - fx * 0.5) * (1.0 - fy * 0.4) * 200.0) as i32 + 25).clamp(0, 255) as u8;
            rgb.extend_from_slice(&[r, g, b]);
        }
    }
    PixelBuffer::new(rgb, width, height, PixelFormat::Rgb8).unwrap()
}

/// Generates a grayscale image with smooth subtle 8-bit luma residuals (many distinct gray levels
/// across mid-tones, suitable for verifying that `WebpLossy` + `FastWire` does not palette-quantize).
fn synthetic_subtle_luma_residuals(width: u32, height: u32) -> PixelBuffer {
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            // Smooth ramp covering luma 90..220 with gentle 2-unit deterministic modulation.
            let base = 90 + ((x * 110) / width.max(1)) as u8;
            let mod_v = (((x + y) % 5) as u8).saturating_mul(2);
            let v = base.saturating_add(mod_v).min(235);
            rgb.extend_from_slice(&[v, v, v]);
        }
    }
    PixelBuffer::new(rgb, width, height, PixelFormat::Rgb8).unwrap()
}

#[cfg(feature = "pdf")]
fn build_minimal_vector_pdf(page_count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");

    let mut offsets: Vec<usize> = Vec::new();
    let push_obj = |buf: &mut Vec<u8>, offs: &mut Vec<usize>, id: usize, body: &str| {
        offs.push(buf.len());
        buf.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };

    // Object 1: Catalog
    push_obj(
        &mut out,
        &mut offsets,
        1,
        "<< /Type /Catalog /Pages 2 0 R >>",
    );

    // Object 2: Pages
    let kids: String = (0..page_count)
        .map(|i| format!("{} 0 R", 3 + i * 2))
        .collect::<Vec<_>>()
        .join(" ");
    push_obj(
        &mut out,
        &mut offsets,
        2,
        &format!("<< /Type /Pages /Kids [ {kids} ] /Count {page_count} >>"),
    );

    // Each page takes 2 objects: Page dict and Content stream.
    for i in 0..page_count {
        let page_id = 3 + i * 2;
        let content_id = page_id + 1;
        push_obj(
            &mut out,
            &mut offsets,
            page_id,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents {content_id} 0 R >>"
            ),
        );
        // Draw crisp dark lines and blocks on white page background.
        let stream = format!(
            "0.05 0.05 0.05 rg 20 {} 160 12 re f 20 80 120 10 re f 20 120 140 10 re f",
            30 + (i % 5) * 6
        );
        push_obj(
            &mut out,
            &mut offsets,
            content_id,
            &format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
        );
    }

    let xref_offset = out.len();
    let total_objs = offsets.len() + 1;
    out.extend_from_slice(format!("xref\n0 {total_objs}\n").as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n")
            .as_bytes(),
    );
    out
}

#[test]
fn near_bilevel_auto_selects_palette_webp_and_beats_single_tile_avif() {
    let scan = synthetic_scanned_text(256, 256);
    let stats = classify_image(scan.as_view());
    assert_eq!(stats.class, ContentClass::NearBilevel);
    assert!(stats.is_grayscale);
    assert!(!stats.has_alpha);
    assert!(stats.near_bw_ratio >= 0.90);

    let auto_opts = OptimizeOptions {
        mode: EncodeMode::Auto,
        target_ssimulacra2: Some(80.5),
        speed_preset: SpeedPreset::FastWire,
        ..Default::default()
    };
    let auto_res = optimize_pixels(scan.as_view(), &auto_opts).unwrap();
    assert_eq!(auto_res.format, OutputFormat::Webp);
    assert!(matches!(auto_res.palette_bits, Some(1..=3)));
    assert!(auto_res.met_target);
    assert!(auto_res.ssimulacra2.unwrap() >= 80.5);

    let single_tile_avif_opts = OptimizeOptions {
        mode: EncodeMode::Avif,
        target_ssimulacra2: Some(80.5),
        tile_grid: Some((0, 0)),
        speed_preset: SpeedPreset::FastWire,
        ..Default::default()
    };
    let avif_res = optimize_pixels(scan.as_view(), &single_tile_avif_opts).unwrap();
    assert_eq!(avif_res.format, OutputFormat::Avif);
    assert!(
        auto_res.bytes.len() < avif_res.bytes.len(),
        "expected palette WebP ({} B) to beat single-tile AVIF ({} B) on scanned text",
        auto_res.bytes.len(),
        avif_res.bytes.len()
    );
}

#[test]
fn color_photo_auto_selects_2x2_tiled_avif_meeting_ssimulacra2() {
    let photo = synthetic_color_photo(192, 192);
    let stats = classify_image(photo.as_view());
    assert_eq!(stats.class, ContentClass::Color);
    assert!(!stats.is_grayscale);

    let opts = OptimizeOptions {
        mode: EncodeMode::Auto,
        target_ssimulacra2: Some(80.5),
        speed_preset: SpeedPreset::FastWire,
        tile_grid: Some((1, 1)),
        ..Default::default()
    };
    let res = optimize_pixels(photo.as_view(), &opts).unwrap();
    assert_eq!(res.format, OutputFormat::Avif);
    assert_eq!(res.content_class, ContentClass::Color);
    assert!(res.palette_bits.is_none());
    assert!(res.met_target);
    assert!(
        res.ssimulacra2.unwrap() >= 80.5,
        "expected SSIMULACRA2 >= 80.5, got {:?}",
        res.ssimulacra2
    );
}

#[test]
fn webp_lossy_fast_wire_preserves_subtle_8bit_luma_residuals() {
    let subtle = synthetic_subtle_luma_residuals(160, 160);
    let opts = OptimizeOptions {
        mode: EncodeMode::WebpLossy,
        speed_preset: SpeedPreset::FastWire,
        fixed_quality: Some(90),
        target_ssimulacra2: Some(80.5),
        ..Default::default()
    };
    let res = optimize_pixels(subtle.as_view(), &opts).unwrap();
    assert_eq!(res.format, OutputFormat::Webp);
    assert!(res.palette_bits.is_none());

    let decoded = decode_to_rgb8(&res.bytes).unwrap();
    let unique_luma: BTreeSet<u8> = decoded
        .bytes()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|px| px[0])
        .collect();
    assert!(
        unique_luma.len() > 24,
        "WebpLossy FastWire must not quantize to 1/2/3-bit palette; got only {} unique luma levels",
        unique_luma.len()
    );
}

#[test]
fn encode_dual_and_decode_round_trip_both_avif_and_webp() {
    let photo = synthetic_color_photo(128, 128);
    let opts = DualEncodeOptions {
        avif: OptimizeOptions {
            mode: EncodeMode::Avif,
            speed_preset: SpeedPreset::FastWire,
            fixed_quality: Some(72),
            ..Default::default()
        },
        webp: OptimizeOptions {
            mode: EncodeMode::WebpLossy,
            speed_preset: SpeedPreset::FastWire,
            fixed_quality: Some(80),
            ..Default::default()
        },
    };
    let dual = encode_dual(photo.as_view(), &opts).unwrap();
    assert_eq!(dual.avif.format, OutputFormat::Avif);
    assert_eq!(dual.webp.format, OutputFormat::Webp);

    let avif_rgb = decode_to_rgb8(&dual.avif.bytes).unwrap();
    let avif_rgba = decode_to_rgba8(&dual.avif.bytes).unwrap();
    assert_eq!((avif_rgb.width(), avif_rgb.height()), (128, 128));
    assert_eq!(avif_rgb.format(), PixelFormat::Rgb8);
    assert_eq!(avif_rgba.format(), PixelFormat::Rgba8);

    let webp_rgb = decode_to_rgb8(&dual.webp.bytes).unwrap();
    let webp_rgba = decode_to_rgba8(&dual.webp.bytes).unwrap();
    assert_eq!((webp_rgb.width(), webp_rgb.height()), (128, 128));
    assert_eq!(webp_rgb.format(), PixelFormat::Rgb8);
    assert_eq!(webp_rgba.format(), PixelFormat::Rgba8);

    // Also verify `optimize_bytes` starting from an encoded PNG.
    let mut png_bytes = Vec::new();
    photo
        .to_dynamic_image()
        .unwrap()
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .unwrap();
    let from_png = optimize_bytes(
        &png_bytes,
        &OptimizeOptions {
            mode: EncodeMode::Avif,
            speed_preset: SpeedPreset::FastWire,
            fixed_quality: Some(70),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(from_png.format, OutputFormat::Avif);
    assert_eq!((from_png.width, from_png.height), (128, 128));
}

#[test]
fn generate_preview_resizes_proportionally_to_max_480_and_outputs_valid_webp() {
    let large = synthetic_color_photo(960, 640);
    let preview = generate_preview(large.as_view(), &PreviewOptions::default()).unwrap();
    assert_eq!(preview.width, 480);
    assert_eq!(preview.height, 320);
    let decoded = decode_to_rgb8(&preview.bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (480, 320));

    // Small images must never upscale.
    let small = synthetic_color_photo(200, 120);
    let small_prev = generate_preview(small.as_view(), &PreviewOptions::default()).unwrap();
    assert_eq!((small_prev.width, small_prev.height), (200, 120));
}

#[test]
fn webp_riff_vp8x_metadata_muxer_round_trips_icc_exif_xmp() {
    let photo = synthetic_color_photo(64, 48);
    // Odd-length payloads exercise RIFF 1-byte zero padding in addition to VP8X flags.
    let metadata = WebpMetadata {
        icc: Some(b"odd-icc-profile-123".to_vec()),
        exif: Some(b"II*\0\x08\0\0\0\0\0\0\0\x01".to_vec()),
        xmp: Some(b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">ok</x:xmpmeta>".to_vec()),
    };

    let raw_webp = WebpBackend
        .encode_lossy(
            photo.as_view(),
            &WebpLossyParams {
                quality: 80.0,
                method: 2,
                ..Default::default()
            },
        )
        .unwrap();
    let muxed = mux_webp_metadata(&raw_webp, &metadata).unwrap();

    // Extracted metadata must match byte-for-byte.
    let extracted = extract_webp_metadata(&muxed).unwrap();
    assert_eq!(extracted, metadata);

    // The muxed Extended WebP must decode cleanly through libwebp.
    let decoded = decode_to_rgb8(&muxed).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (64, 48));

    // Also verify pipeline MetadataPolicy::Preserve preserves metadata on WebP output.
    let preserved = optimize_pixels(
        photo.as_view(),
        &OptimizeOptions {
            mode: EncodeMode::WebpLossy,
            speed_preset: SpeedPreset::FastWire,
            fixed_quality: Some(80),
            metadata_policy: MetadataPolicy::Preserve,
            metadata: oxiimg::ImageMetadata {
                icc: metadata.icc.clone(),
                exif: metadata.exif.clone(),
                xmp: metadata.xmp.clone(),
                cicp: None,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(extract_webp_metadata(&preserved.bytes).unwrap(), metadata);
}

#[test]
fn bounded_search_selects_smallest_verified_bytes_and_handles_unmet_target() {
    let cfg = SearchConfig {
        target_score: 80.5,
        tolerance: 0.5,
        q_min: 20,
        q_max: 96,
        max_probes: 5,
    };

    let mut probed = Vec::new();
    let result = search_quality(&cfg, |q| {
        probed.push(q);
        // Synthetic smooth score curve reaching 80.5 around q=62, bytes grow monotonically with q.
        let score = 40.0 + f64::from(q) * 0.66;
        let bytes = usize::from(q) * 100;
        Ok((score, bytes, q))
    })
    .unwrap();

    assert!(result.met_target);
    assert!(result.best.score >= 80.5);
    assert!(result.probes_used <= 5);
    // Verify no duplicate quality probes occurred.
    let unique: BTreeSet<u8> = probed.iter().copied().collect();
    assert_eq!(unique.len(), probed.len());

    // Verify unmet target returns transparent `met_target = false` and probes `q_max`.
    let impossible = search_quality(&cfg, |q| {
        let score = 50.0 + f64::from(q) * 0.2; // max 69.2 at q=96 < 80.5
        Ok((score, usize::from(q) * 100, q))
    })
    .unwrap();
    assert!(!impossible.met_target);
    assert_eq!(impossible.best.quality, 96);
}

#[test]
fn zero_copy_views_validate_strides_and_convert_cleanly() {
    let photo = synthetic_color_photo(16, 12);
    let rgb_view = photo.as_rgb8_view().unwrap();
    assert_eq!((rgb_view.width(), rgb_view.height()), (16, 12));
    assert_eq!(rgb_view.stride(), 48);

    // Verify padded stride view unpacks cleanly.
    let mut padded = Vec::new();
    for y in 0..12 {
        padded.extend_from_slice(photo.as_view().row(y));
        padded.extend_from_slice(&[0u8; 8]);
    }
    let strided = oxiimg::Rgb8View::new(&padded, 16, 12, 56).unwrap();
    assert!(!strided.as_image_view().is_packed());
    assert_eq!(
        strided.as_image_view().to_packed_bytes().as_ref(),
        photo.bytes()
    );
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_feature_renders_optimizes_and_enforces_resource_limits() {
    let pdf_bytes = build_minimal_vector_pdf(1);
    let opts = oxiimg::PdfRenderOptions {
        dpi: Some(72.0),
        max_pages: 10,
        max_pixels_per_page: 2_000_000,
        optimize: OptimizeOptions {
            mode: EncodeMode::Auto,
            target_ssimulacra2: Some(80.5),
            speed_preset: SpeedPreset::FastWire,
            ..Default::default()
        },
        preview: Some(PreviewOptions::default()),
        ..Default::default()
    };

    let page_buf = oxiimg::render_pdf_page(&pdf_bytes, 0, &opts).unwrap();
    assert_eq!((page_buf.width(), page_buf.height()), (200, 200));

    let results = oxiimg::optimize_pdf(&pdf_bytes, &opts).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].page_index, 0);
    assert_eq!(results[0].optimized.width, 200);
    assert_eq!(results[0].optimized.height, 200);
    assert!(results[0].preview.is_some());

    // Enforce max_pages cap.
    let three_page_pdf = build_minimal_vector_pdf(3);
    let tight_pages = oxiimg::PdfRenderOptions {
        max_pages: 2,
        ..opts.clone()
    };
    assert!(matches!(
        oxiimg::optimize_pdf(&three_page_pdf, &tight_pages),
        Err(OxiimgError::ResourceLimit(_))
    ));

    // Enforce max_pixels_per_page OOM guard.
    let tight_pixels = oxiimg::PdfRenderOptions {
        dpi: Some(300.0),
        max_pixels_per_page: 10_000,
        ..opts
    };
    assert!(matches!(
        oxiimg::optimize_pdf(&pdf_bytes, &tight_pixels),
        Err(OxiimgError::ResourceLimit(_))
    ));
}
