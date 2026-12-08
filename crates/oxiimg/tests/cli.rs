#![cfg(feature = "cli")]

#[cfg(feature = "pdf")]
use std::fs;
use std::process::Command;

use image::{ImageBuffer, Rgb};
use serde_json::Value;
use tempfile::tempdir;

fn write_sample_png(path: &std::path::Path) {
    let img = ImageBuffer::from_fn(96, 96, |x, y| {
        Rgb([
            ((x * 255) / 96) as u8,
            ((y * 255) / 96) as u8,
            (((x + y) * 127) / 192) as u8,
        ])
    });
    img.save(path).unwrap();
}

#[cfg(feature = "pdf")]
fn write_sample_pdf(path: &std::path::Path) {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();
    let mut push_obj = |id: usize, body: &str| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n{body}\nendobj\n").as_bytes());
    };
    push_obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(2, "<< /Type /Pages /Kids [ 3 0 R ] /Count 1 >>");
    push_obj(
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 120] /Contents 4 0 R >>",
    );
    let stream = "0.1 0.1 0.1 rg 15 40 90 15 re f";
    push_obj(
        4,
        &format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
    );
    let xref = out.len();
    out.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    fs::write(path, out).unwrap();
}

#[test]
fn cli_optimize_dual_inspect_and_pdf_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_oxiimg");
    let dir = tempdir().unwrap();
    let input_png = dir.path().join("input.png");
    write_sample_png(&input_png);

    // 1. `oxiimg inspect --json`
    let inspect_out = Command::new(bin)
        .args(["inspect", input_png.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(
        inspect_out.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );
    let inspect_json: Value = serde_json::from_slice(&inspect_out.stdout).unwrap();
    assert_eq!(inspect_json["width"], 96);
    assert_eq!(inspect_json["height"], 96);
    assert_eq!(inspect_json["content_class"], "color");

    // 2. `oxiimg optimize --preview --json`
    let out_avif = dir.path().join("out.avif");
    let out_prev = dir.path().join("preview.webp");
    let opt_out = Command::new(bin)
        .args([
            "optimize",
            input_png.to_str().unwrap(),
            "-o",
            out_avif.to_str().unwrap(),
            "--format",
            "auto",
            "--preset",
            "fast-wire",
            "--target-ssim2",
            "80.5",
            "--preview",
            out_prev.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        opt_out.status.success(),
        "optimize failed: {}",
        String::from_utf8_lossy(&opt_out.stderr)
    );
    let opt_json: Value = serde_json::from_slice(&opt_out.stdout).unwrap();
    assert_eq!(opt_json["format"], "avif");
    assert!(out_avif.exists());
    assert!(out_prev.exists());

    // 3. `oxiimg dual --json`
    let dual_avif = dir.path().join("nested/avif/dual.avif");
    let dual_webp = dir.path().join("nested/webp/dual.webp");
    let dual_out = Command::new(bin)
        .args([
            "dual",
            input_png.to_str().unwrap(),
            "--avif",
            dual_avif.to_str().unwrap(),
            "--webp",
            dual_webp.to_str().unwrap(),
            "--preset",
            "fast-wire",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        dual_out.status.success(),
        "dual failed: {}",
        String::from_utf8_lossy(&dual_out.stderr)
    );
    let dual_json: Value = serde_json::from_slice(&dual_out.stdout).unwrap();
    assert!(dual_json["avif_bytes"].as_u64().unwrap() > 0);
    assert!(dual_json["webp_bytes"].as_u64().unwrap() > 0);
    assert!(dual_avif.exists());
    assert!(dual_webp.exists());

    // 4. `oxiimg pdf --json` (when compiled with `pdf` feature)
    #[cfg(feature = "pdf")]
    {
        let sample_pdf = dir.path().join("sample.pdf");
        let pdf_out_dir = dir.path().join("pdf_pages");
        write_sample_pdf(&sample_pdf);
        let pdf_out = Command::new(bin)
            .args([
                "pdf",
                sample_pdf.to_str().unwrap(),
                "-o",
                pdf_out_dir.to_str().unwrap(),
                "--dpi",
                "72",
                "--preset",
                "fast-wire",
                "--preview",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            pdf_out.status.success(),
            "pdf command failed: {}",
            String::from_utf8_lossy(&pdf_out.stderr)
        );
        let pdf_json: Value = serde_json::from_slice(&pdf_out.stdout).unwrap();
        assert_eq!(pdf_json["pages_processed"], 1);
        assert!(pdf_out_dir.join("page-0001-preview.webp").exists());
    }
}
