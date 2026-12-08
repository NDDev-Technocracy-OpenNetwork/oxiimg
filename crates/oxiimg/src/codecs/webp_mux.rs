//! Pure-safe WebP RIFF / VP8X metadata muxer and parser (`ICCP`, `EXIF`, `XMP `).

use crate::error::OxiimgError;

const RIFF_MAGIC: &[u8; 4] = b"RIFF";
const WEBP_MAGIC: &[u8; 4] = b"WEBP";

const VP8X_FLAG_ICC: u8 = 0x20;
const VP8X_FLAG_ALPHA: u8 = 0x10;
const VP8X_FLAG_EXIF: u8 = 0x08;
const VP8X_FLAG_XMP: u8 = 0x04;
const VP8X_FLAG_ANIMATION: u8 = 0x02;

/// Optional ICC, EXIF, and XMP metadata chunks stored in an Extended WebP container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebpMetadata {
    /// Raw ICC profile bytes (`ICCP` chunk).
    pub icc: Option<Vec<u8>>,
    /// Raw EXIF bytes (`EXIF` chunk).
    pub exif: Option<Vec<u8>>,
    /// Raw XMP XML bytes (`XMP ` chunk).
    pub xmp: Option<Vec<u8>>,
}

impl WebpMetadata {
    /// Returns `true` when all metadata fields are empty or `None`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.icc.as_deref().is_none_or(<[u8]>::is_empty)
            && self.exif.as_deref().is_none_or(<[u8]>::is_empty)
            && self.xmp.as_deref().is_none_or(<[u8]>::is_empty)
    }
}

#[derive(Debug, Clone, Copy)]
struct RiffChunk<'a> {
    fourcc: [u8; 4],
    payload: &'a [u8],
}

fn parse_riff_chunks(bytes: &[u8]) -> Result<Vec<RiffChunk<'_>>, OxiimgError> {
    if bytes.len() < 12 {
        return Err(OxiimgError::WebpMux(
            "WebP input shorter than 12 bytes".to_owned(),
        ));
    }
    if &bytes[0..4] != RIFF_MAGIC || &bytes[8..12] != WEBP_MAGIC {
        return Err(OxiimgError::WebpMux(
            "input is not a RIFF/WEBP container".to_owned(),
        ));
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let total_end = riff_size
        .checked_add(8)
        .ok_or_else(|| OxiimgError::WebpMux("RIFF chunk size overflow".to_owned()))?;
    if total_end < 12 {
        return Err(OxiimgError::WebpMux(format!(
            "invalid RIFF payload size: declared {riff_size} bytes (minimum 4)"
        )));
    }
    if total_end > bytes.len() {
        return Err(OxiimgError::WebpMux(format!(
            "truncated RIFF payload: header declares {total_end} bytes, input has {}",
            bytes.len()
        )));
    }

    let mut chunks = Vec::new();
    let mut cursor = 12usize;
    while cursor < total_end {
        if cursor + 8 > total_end {
            return Err(OxiimgError::WebpMux(
                "truncated WebP chunk header".to_owned(),
            ));
        }
        let fourcc = [
            bytes[cursor],
            bytes[cursor + 1],
            bytes[cursor + 2],
            bytes[cursor + 3],
        ];
        let payload_len = u32::from_le_bytes([
            bytes[cursor + 4],
            bytes[cursor + 5],
            bytes[cursor + 6],
            bytes[cursor + 7],
        ]) as usize;
        let payload_start = cursor + 8;
        let payload_end = payload_start
            .checked_add(payload_len)
            .ok_or_else(|| OxiimgError::WebpMux("chunk size overflow".to_owned()))?;
        if payload_end > total_end {
            return Err(OxiimgError::WebpMux(
                "truncated WebP chunk payload".to_owned(),
            ));
        }
        chunks.push(RiffChunk {
            fourcc,
            payload: &bytes[payload_start..payload_end],
        });
        let padded_len = payload_len + (payload_len & 1);
        cursor = payload_start
            .checked_add(padded_len)
            .ok_or_else(|| OxiimgError::WebpMux("chunk offset overflow".to_owned()))?;
    }
    Ok(chunks)
}

fn parse_canvas_info(chunks: &[RiffChunk<'_>]) -> Result<(u32, u32, bool), OxiimgError> {
    let mut has_alpha = chunks.iter().any(|c| &c.fourcc == b"ALPH");
    let mut has_still_bitstream = false;
    let mut dims: Option<(u32, u32)> = None;

    for chunk in chunks {
        match &chunk.fourcc {
            b"ANIM" | b"ANMF" => {
                return Err(OxiimgError::WebpMux(
                    "animated WebP containers are not supported".to_owned(),
                ));
            }
            b"VP8X" => {
                if chunk.payload.len() < 10 {
                    return Err(OxiimgError::WebpMux("invalid VP8X chunk length".to_owned()));
                }
                if (chunk.payload[0] & VP8X_FLAG_ANIMATION) != 0 {
                    return Err(OxiimgError::WebpMux(
                        "animated WebP containers are not supported".to_owned(),
                    ));
                }
                if (chunk.payload[0] & VP8X_FLAG_ALPHA) != 0 {
                    has_alpha = true;
                }
                let width = read_u24_le(&chunk.payload[4..7]) + 1;
                let height = read_u24_le(&chunk.payload[7..10]) + 1;
                dims = Some((width, height));
            }
            b"VP8 " => {
                if chunk.payload.len() < 10 {
                    return Err(OxiimgError::WebpMux(
                        "invalid VP8 keyframe header".to_owned(),
                    ));
                }
                if chunk.payload[3..6] != [0x9d, 0x01, 0x2a] {
                    return Err(OxiimgError::WebpMux(
                        "missing VP8 keyframe start code".to_owned(),
                    ));
                }
                let raw_w = u16::from_le_bytes([chunk.payload[6], chunk.payload[7]]);
                let raw_h = u16::from_le_bytes([chunk.payload[8], chunk.payload[9]]);
                let width = u32::from(raw_w & 0x3fff);
                let height = u32::from(raw_h & 0x3fff);
                has_still_bitstream = true;
                dims.get_or_insert((width, height));
            }
            b"VP8L" => {
                if chunk.payload.len() < 5 || chunk.payload[0] != 0x2f {
                    return Err(OxiimgError::WebpMux(
                        "invalid VP8L bitstream header".to_owned(),
                    ));
                }
                let bits = u32::from_le_bytes([
                    chunk.payload[1],
                    chunk.payload[2],
                    chunk.payload[3],
                    chunk.payload[4],
                ]);
                let width = (bits & 0x3fff) + 1;
                let height = ((bits >> 14) & 0x3fff) + 1;
                if ((bits >> 28) & 1) != 0 {
                    has_alpha = true;
                }
                has_still_bitstream = true;
                dims.get_or_insert((width, height));
            }
            _ => {}
        }
    }

    if !has_still_bitstream {
        return Err(OxiimgError::WebpMux(
            "WebP container contains no VP8 or VP8L image bitstream chunk".to_owned(),
        ));
    }

    let (width, height) = dims.ok_or_else(|| {
        OxiimgError::WebpMux("WebP container did not report valid canvas dimensions".to_owned())
    })?;
    if width == 0 || height == 0 {
        return Err(OxiimgError::WebpMux(
            "WebP canvas has zero dimensions".to_owned(),
        ));
    }
    Ok((width, height, has_alpha))
}

fn read_u24_le(bytes: &[u8]) -> u32 {
    u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[2]) << 16)
}

fn write_u24_le(out: &mut Vec<u8>, value: u32) -> Result<(), OxiimgError> {
    if value > 0x00ff_ffff {
        return Err(OxiimgError::WebpMux(
            "WebP canvas dimension exceeds 24-bit VP8X limit".to_owned(),
        ));
    }
    out.push((value & 0xff) as u8);
    out.push(((value >> 8) & 0xff) as u8);
    out.push(((value >> 16) & 0xff) as u8);
    Ok(())
}

fn write_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], payload: &[u8]) -> Result<(), OxiimgError> {
    let len = u32::try_from(payload.len())
        .map_err(|_| OxiimgError::WebpMux("metadata chunk exceeds u32 length".to_owned()))?;
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(payload);
    if (payload.len() & 1) == 1 {
        out.push(0);
    }
    Ok(())
}

/// Validates a still WebP container header and returns `(width, height, has_alpha)` without
/// decoding pixel data.
///
/// Rejects truncated RIFF headers, animated WebP (`VP8X` animation bit / `ANIM` / `ANMF`),
/// and containers missing a `VP8 ` or `VP8L` still bitstream chunk.
///
/// # Errors
///
/// Returns [`OxiimgError::WebpMux`] if `webp_bytes` is invalid or animated.
pub fn inspect_webp_canvas(webp_bytes: &[u8]) -> Result<(u32, u32, bool), OxiimgError> {
    let chunks = parse_riff_chunks(webp_bytes)?;
    parse_canvas_info(&chunks)
}

/// Attaches optional `ICCP`, `EXIF`, and `XMP ` chunks to a valid still WebP bitstream by
/// upgrading or rewriting it in the Extended WebP (`VP8X`) container format in pure safe Rust.
///
/// When remuxing an existing Extended WebP, any existing `ICCP`, `EXIF`, or `XMP ` chunk is
/// preserved when the corresponding field in `metadata` is `None`, and replaced when passed as
/// `Some(non_empty)`.
///
/// # Errors
///
/// Returns [`OxiimgError::WebpMux`] if `webp_bytes` is not a valid still WebP RIFF container
/// containing a `VP8 ` or `VP8L` bitstream.
pub fn mux_webp_metadata(
    webp_bytes: &[u8],
    metadata: &WebpMetadata,
) -> Result<Vec<u8>, OxiimgError> {
    let chunks = parse_riff_chunks(webp_bytes)?;
    let (width, height, has_alpha) = parse_canvas_info(&chunks)?;

    if metadata.is_empty() {
        return Ok(webp_bytes.to_vec());
    }

    let mut existing_icc: Option<&[u8]> = None;
    let mut existing_exif: Option<&[u8]> = None;
    let mut existing_xmp: Option<&[u8]> = None;
    for chunk in &chunks {
        match &chunk.fourcc {
            b"ICCP" if !chunk.payload.is_empty() => existing_icc = Some(chunk.payload),
            b"EXIF" if !chunk.payload.is_empty() => existing_exif = Some(chunk.payload),
            b"XMP " if !chunk.payload.is_empty() => existing_xmp = Some(chunk.payload),
            _ => {}
        }
    }

    let icc = match metadata.icc.as_deref() {
        Some(b) if !b.is_empty() => Some(b),
        _ => existing_icc,
    };
    let exif = match metadata.exif.as_deref() {
        Some(b) if !b.is_empty() => Some(b),
        _ => existing_exif,
    };
    let xmp = match metadata.xmp.as_deref() {
        Some(b) if !b.is_empty() => Some(b),
        _ => existing_xmp,
    };

    let mut flags = 0u8;
    if icc.is_some() {
        flags |= VP8X_FLAG_ICC;
    }
    if has_alpha {
        flags |= VP8X_FLAG_ALPHA;
    }
    if exif.is_some() {
        flags |= VP8X_FLAG_EXIF;
    }
    if xmp.is_some() {
        flags |= VP8X_FLAG_XMP;
    }

    let mut vp8x_payload = Vec::with_capacity(10);
    vp8x_payload.push(flags);
    vp8x_payload.extend_from_slice(&[0u8; 3]);
    write_u24_le(&mut vp8x_payload, width - 1)?;
    write_u24_le(&mut vp8x_payload, height - 1)?;

    let mut body = Vec::with_capacity(
        webp_bytes.len()
            + 32
            + icc.map_or(0, <[u8]>::len)
            + exif.map_or(0, <[u8]>::len)
            + xmp.map_or(0, <[u8]>::len),
    );
    body.extend_from_slice(WEBP_MAGIC);
    write_chunk(&mut body, b"VP8X", &vp8x_payload)?;

    if let Some(icc_bytes) = icc {
        write_chunk(&mut body, b"ICCP", icc_bytes)?;
    }

    for chunk in &chunks {
        if matches!(&chunk.fourcc, b"ALPH" | b"VP8 " | b"VP8L") {
            write_chunk(&mut body, &chunk.fourcc, chunk.payload)?;
        }
    }

    if let Some(exif_bytes) = exif {
        write_chunk(&mut body, b"EXIF", exif_bytes)?;
    }
    if let Some(xmp_bytes) = xmp {
        write_chunk(&mut body, b"XMP ", xmp_bytes)?;
    }

    let riff_len = u32::try_from(body.len())
        .map_err(|_| OxiimgError::WebpMux("muxed WebP exceeds RIFF 4 GiB limit".to_owned()))?;
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(RIFF_MAGIC);
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Extracts `ICCP`, `EXIF`, and `XMP ` metadata chunks from a WebP RIFF bitstream.
///
/// # Errors
///
/// Returns [`OxiimgError::WebpMux`] if `webp_bytes` is not a valid WebP RIFF container.
pub fn extract_webp_metadata(webp_bytes: &[u8]) -> Result<WebpMetadata, OxiimgError> {
    let chunks = parse_riff_chunks(webp_bytes)?;
    let mut meta = WebpMetadata::default();
    for chunk in chunks {
        match &chunk.fourcc {
            b"ICCP" => meta.icc = Some(chunk.payload.to_vec()),
            b"EXIF" => meta.exif = Some(chunk.payload.to_vec()),
            b"XMP " => meta.xmp = Some(chunk.payload.to_vec()),
            _ => {}
        }
    }
    Ok(meta)
}

/// Returns `true` if `bytes` starts with a `RIFF....WEBP` header.
#[must_use]
pub fn is_webp_header(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == RIFF_MAGIC && &bytes[8..12] == WEBP_MAGIC
}
