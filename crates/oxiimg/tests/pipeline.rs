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

#[test]
fn small_4x4_image_reports_honest_met_target_for_requested_and_unrequested_targets() {
    let tiny = synthetic_color_photo(4, 4);
    for mode in [
        EncodeMode::Auto,
        EncodeMode::Avif,
        EncodeMode::WebpLossy,
        EncodeMode::WebpLosslessPalette,
    ] {
        let with_target = optimize_pixels(
            tiny.as_view(),
            &OptimizeOptions {
                mode,
                target_ssimulacra2: Some(80.5),
                speed_preset: SpeedPreset::FastWire,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(with_target.ssimulacra2, None, "mode={mode:?}");
        assert!(
            !with_target.met_target,
            "4x4 image with requested target must not claim met_target=true (mode={mode:?})"
        );

        let without_target = optimize_pixels(
            tiny.as_view(),
            &OptimizeOptions {
                mode,
                target_ssimulacra2: None,
                speed_preset: SpeedPreset::FastWire,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(without_target.ssimulacra2, None, "mode={mode:?}");
        assert!(
            without_target.met_target,
            "4x4 image with target=None must report met_target=true (mode={mode:?})"
        );
    }
}

#[test]
fn webp_muxer_rejects_vp8x_only_animated_and_short_riff_and_preserves_existing_metadata() {
    // 1. riff_size < 4 (total_end < 12) rejected.
    let short_riff = [b'R', b'I', b'F', b'F', 2, 0, 0, 0, b'W', b'E', b'B', b'P'];
    assert!(matches!(
        mux_webp_metadata(&short_riff, &WebpMetadata::default()),
        Err(OxiimgError::WebpMux(_))
    ));

    // 2. VP8X-only container with no VP8 / VP8L image bitstream chunk rejected.
    let mut vp8x_only = Vec::new();
    vp8x_only.extend_from_slice(b"RIFF");
    vp8x_only.extend_from_slice(&22u32.to_le_bytes()); // "WEBP"(4) + "VP8X"(4) + len(4) + payload(10)
    vp8x_only.extend_from_slice(b"WEBP");
    vp8x_only.extend_from_slice(b"VP8X");
    vp8x_only.extend_from_slice(&10u32.to_le_bytes());
    vp8x_only.extend_from_slice(&[0u8; 4]);
    vp8x_only.extend_from_slice(&[15, 0, 0]); // width = 16
    vp8x_only.extend_from_slice(&[15, 0, 0]); // height = 16
    assert!(matches!(
        mux_webp_metadata(
            &vp8x_only,
            &WebpMetadata {
                exif: Some(b"II*\0\x08\0\0\0\0\0\0\0".to_vec()),
                ..Default::default()
            }
        ),
        Err(OxiimgError::WebpMux(_))
    ));

    // 3. Animated WebP (VP8X animation bit 0x02 + ANIM chunk) rejected.
    let mut anim_webp = Vec::new();
    let payload_len = 4 + 18 + 14; // WEBP + VP8X(8+10) + ANIM(8+6)
    anim_webp.extend_from_slice(b"RIFF");
    anim_webp.extend_from_slice(&(payload_len as u32).to_le_bytes());
    anim_webp.extend_from_slice(b"WEBP");
    anim_webp.extend_from_slice(b"VP8X");
    anim_webp.extend_from_slice(&10u32.to_le_bytes());
    anim_webp.extend_from_slice(&[0x02, 0, 0, 0]); // animation bit set
    anim_webp.extend_from_slice(&[15, 0, 0]);
    anim_webp.extend_from_slice(&[15, 0, 0]);
    anim_webp.extend_from_slice(b"ANIM");
    anim_webp.extend_from_slice(&6u32.to_le_bytes());
    anim_webp.extend_from_slice(&[0u8; 6]);
    assert!(matches!(
        mux_webp_metadata(&anim_webp, &WebpMetadata::default()),
        Err(OxiimgError::WebpMux(_))
    ));

    // 4. Preserving existing ICCP when remuxing new EXIF.
    let photo = synthetic_color_photo(32, 32);
    let raw = WebpBackend
        .encode_lossy(
            photo.as_view(),
            &WebpLossyParams {
                quality: 80.0,
                method: 2,
                ..Default::default()
            },
        )
        .unwrap();
    let icc_payload = b"existing-icc-profile-bytes".to_vec();
    let exif_payload = b"II*\0\x08\0\0\0\0\0\0\0".to_vec();

    let with_icc = mux_webp_metadata(
        &raw,
        &WebpMetadata {
            icc: Some(icc_payload.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let with_icc_and_exif = mux_webp_metadata(
        &with_icc,
        &WebpMetadata {
            exif: Some(exif_payload.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let extracted = extract_webp_metadata(&with_icc_and_exif).unwrap();
    assert_eq!(extracted.icc.as_deref(), Some(icc_payload.as_slice()));
    assert_eq!(extracted.exif.as_deref(), Some(exif_payload.as_slice()));
    let decoded = decode_to_rgb8(&with_icc_and_exif).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (32, 32));
}

#[test]
fn webp_decoder_rejects_oversized_canvas_before_allocating() {
    // Craft a minimal valid VP8X + dummy VP8L header declaring 40000x40000 (> MAX_IMAGE_DIMENSION).
    let mut bomb = Vec::new();
    let vp8x_chunk = 8 + 10;
    let vp8l_chunk = 8 + 6; // 5 bytes + 1 pad
    let riff_size = (4 + vp8x_chunk + vp8l_chunk) as u32;
    bomb.extend_from_slice(b"RIFF");
    bomb.extend_from_slice(&riff_size.to_le_bytes());
    bomb.extend_from_slice(b"WEBP");
    bomb.extend_from_slice(b"VP8X");
    bomb.extend_from_slice(&10u32.to_le_bytes());
    bomb.extend_from_slice(&[0u8; 4]);
    let dim_minus_one: u32 = oxiimg::MAX_IMAGE_DIMENSION; // width = MAX + 1
    bomb.extend_from_slice(&[
        (dim_minus_one & 0xff) as u8,
        ((dim_minus_one >> 8) & 0xff) as u8,
        ((dim_minus_one >> 16) & 0xff) as u8,
    ]);
    bomb.extend_from_slice(&[15, 0, 0]);
    bomb.extend_from_slice(b"VP8L");
    bomb.extend_from_slice(&5u32.to_le_bytes());
    bomb.extend_from_slice(&[0x2f, 0, 0, 0, 0, 0]);

    assert!(matches!(
        WebpBackend.decode(&bomb),
        Err(OxiimgError::ResourceLimit(_))
    ));

    // Also verify ImageView::new rejects dimensions above MAX_IMAGE_DIMENSION.
    assert!(matches!(
        oxiimg::ImageView::new(
            &[0u8; 16],
            oxiimg::MAX_IMAGE_DIMENSION + 1,
            1,
            (oxiimg::MAX_IMAGE_DIMENSION as usize) + 1,
            PixelFormat::Gray8
        ),
        Err(OxiimgError::ResourceLimit(_))
    ));
}

#[test]
fn search_enforces_bounds_handles_non_monotonic_curve_and_picks_smallest_verified_bytes() {
    // Reject out-of-range max_probes (> 6) and target_score (< 60.0 or > 99.0).
    assert!(matches!(
        search_quality(
            &SearchConfig {
                max_probes: 7,
                ..Default::default()
            },
            |_| Ok((85.0, 100, ()))
        ),
        Err(OxiimgError::InvalidParameter {
            name: "max_probes",
            ..
        })
    ));
    assert!(matches!(
        search_quality(
            &SearchConfig {
                target_score: 50.0,
                ..Default::default()
            },
            |_| Ok((85.0, 100, ()))
        ),
        Err(OxiimgError::InvalidParameter {
            name: "target_score",
            ..
        })
    ));

    // Non-monotonic curve + cache hit + smallest verified byte selection among multiple meeting probes.
    let cfg = SearchConfig {
        target_score: 80.5,
        tolerance: 0.1,
        q_min: 40,
        q_max: 90,
        max_probes: 6,
    };
    let mut eval_counts = std::collections::BTreeMap::<u8, usize>::new();
    let res = search_quality(&cfg, |q| {
        *eval_counts.entry(q).or_default() += 1;
        // Non-monotonic dip in the middle, with two meeting regions where q=70 is smaller than q=66.
        let (score, bytes) = match q {
            66 => (82.0, 9000),
            60..=65 => (76.0, 7000), // dip below target
            67..=72 => (81.5, 6200), // meets target AND smaller bytes than q=66!
            _ if q > 72 => (88.0, 12000),
            _ => (68.0, 5000),
        };
        Ok((score, bytes, q))
    })
    .unwrap();

    // Every probed quality must have been evaluated at most once (cache prevents duplicates).
    assert!(eval_counts.values().all(|&c| c == 1));
    assert!(res.met_target);
    assert!(res.best.score >= 80.5);
    assert!(res.probes_used <= 6);
    // Verify `best` has the strictly smallest byte count among all target-meeting history entries.
    let min_meeting_bytes = res
        .history
        .iter()
        .filter(|&&(_, score, _)| score >= 80.5)
        .map(|&(_, _, bytes)| bytes)
        .min()
        .unwrap();
    assert_eq!(res.best.bytes_len, min_meeting_bytes);
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_enforces_max_input_bytes_subpixel_scale_and_duration_budget() {
    let pdf_bytes = build_minimal_vector_pdf(2);

    // 1. Enforce max_input_bytes before parsing.
    let tiny_input_cap = oxiimg::PdfRenderOptions {
        max_input_bytes: 32,
        ..Default::default()
    };
    assert!(matches!(
        oxiimg::optimize_pdf(&pdf_bytes, &tiny_input_cap),
        Err(OxiimgError::ResourceLimit(_))
    ));
    assert!(matches!(
        oxiimg::render_pdf_page(&pdf_bytes, 0, &tiny_input_cap),
        Err(OxiimgError::ResourceLimit(_))
    ));

    // 2. Reject sub-pixel scale (pt_w=200, dpi=0.1 -> scaled_w = 0.277 < 1.0).
    let subpixel_opts = oxiimg::PdfRenderOptions {
        dpi: Some(0.1),
        ..Default::default()
    };
    assert!(matches!(
        oxiimg::render_pdf_page(&pdf_bytes, 0, &subpixel_opts),
        Err(OxiimgError::InvalidParameter { .. })
    ));

    // 3. Enforce cooperative max_total_duration budget.
    let zero_budget = oxiimg::PdfRenderOptions {
        dpi: Some(72.0),
        max_total_duration: Some(std::time::Duration::ZERO),
        ..Default::default()
    };
    assert!(matches!(
        oxiimg::optimize_pdf(&pdf_bytes, &zero_budget),
        Err(OxiimgError::ResourceLimit(_))
    ));
}
