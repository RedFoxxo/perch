//! Screenshots on Windows arrive as full-size PNGs; perch shrinks them to the agent's
//! max edge itself, so a 4K window costs the same tokens as on Linux. Only what Go's
//! image/png writes is read: 8-bit, not interlaced, gray, gray+alpha, RGB or RGBA.

use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

/// The most pixels perch decodes (a few 8K screens): a bigger header is refused before any memory is set aside.
const MAX_PIXELS: usize = 1 << 26;

const SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

pub struct Fitted {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The PNG scaled down so its longest side is at most `max_edge`; returned as it is when it already fits.
pub fn fit_png(png: Vec<u8>, max_edge: f64) -> Result<Fitted, String> {
    let (width, height) = png_size(&png)?;
    if f64::from(width.max(height)) <= max_edge {
        return Ok(Fitted { png, width, height });
    }
    let rgb = decode_png(&png)?;
    let scale = max_edge / f64::from(width.max(height));
    let fit = |side: u32| (crate::js::round(f64::from(side) * scale) as u32).max(1);
    let (ow, oh) = (fit(width), fit(height));
    let small = shrink(
        &rgb,
        width as usize,
        height as usize,
        ow as usize,
        oh as usize,
    );
    Ok(Fitted {
        png: encode_rgb(&small, ow, oh),
        width: ow,
        height: oh,
    })
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Width and height from the header, without decoding.
pub fn png_size(png: &[u8]) -> Result<(u32, u32), String> {
    if !png.starts_with(&SIGNATURE) {
        return Err("not a PNG".into());
    }
    match (be32(png, 16), be32(png, 20)) {
        (Some(width), Some(height)) => Ok((width, height)),
        _ => Err("not a PNG".into()),
    }
}

/// RGB pixels, row by row; alpha is dropped, since screenshots are opaque.
pub fn decode_png(png: &[u8]) -> Result<Vec<u8>, String> {
    let (width, height) = png_size(png)?;
    let (w, h) = (width as usize, height as usize);
    let header = png.get(24..29).ok_or("not a PNG")?;
    let (bit_depth, color_type, interlace) = (header[0], header[1], header[4]);
    let channels = match color_type {
        0 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 0,
    };
    if bit_depth != 8 || channels == 0 || interlace != 0 {
        return Err(format!(
            "unsupported PNG (bit depth {bit_depth}, color type {color_type}, interlace {interlace})"
        ));
    }
    let mut idat = Vec::new();
    let mut at = 8;
    while let (Some(length), Some(kind)) = (be32(png, at), png.get(at + 4..at + 8)) {
        let length = length as usize;
        if kind == b"IEND" {
            break;
        }
        if kind == b"IDAT" {
            idat.extend_from_slice(
                png.get(at + 8..at + 8 + length)
                    .ok_or("the PNG is cut short")?,
            );
        }
        at += 12 + length;
    }
    if w.saturating_mul(h) > MAX_PIXELS {
        return Err(format!(
            "the PNG is too large to shrink ({width}×{height} px)"
        ));
    }
    let stride = w * channels;
    let expected = h * (stride + 1);
    let mut raw = Vec::with_capacity(expected);
    // More data than the header says is no picture of that size: stop reading it.
    ZlibDecoder::new(idat.as_slice())
        .take(expected as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("the PNG's data cannot be read: {e}"))?;
    if raw.len() < expected {
        return Err("the PNG is cut short".into());
    }
    let mut pixels = vec![0u8; h * stride];
    for y in 0..h {
        let filter = raw[y * (stride + 1)];
        let src = y * (stride + 1) + 1;
        let row = y * stride;
        for i in 0..stride {
            let a = if i >= channels {
                pixels[row + i - channels]
            } else {
                0
            };
            let b = if y > 0 { pixels[row - stride + i] } else { 0 };
            let c = if y > 0 && i >= channels {
                pixels[row - stride + i - channels]
            } else {
                0
            };
            let x = raw[src + i];
            pixels[row + i] = match filter {
                0 => x,
                1 => x.wrapping_add(a),
                2 => x.wrapping_add(b),
                3 => x.wrapping_add(((u16::from(a) + u16::from(b)) >> 1) as u8),
                4 => x.wrapping_add(paeth(a, b, c)),
                other => return Err(format!("bad PNG filter {other}")),
            };
        }
    }
    drop(raw);
    if channels == 3 {
        return Ok(pixels);
    }
    let mut rgb = Vec::with_capacity(w * h * 3);
    for p in pixels.chunks_exact(channels) {
        if channels < 3 {
            rgb.extend_from_slice(&[p[0], p[0], p[0]]);
        } else {
            rgb.extend_from_slice(&p[..3]);
        }
    }
    Ok(rgb)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a16, b16, c16) = (i16::from(a), i16::from(b), i16::from(c));
    let p = a16 + b16 - c16;
    let (pa, pb, pc) = ((p - a16).abs(), (p - b16).abs(), (p - c16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Box filter: each output pixel is the average of the input pixels it covers.
fn shrink(rgb: &[u8], w: usize, h: usize, ow: usize, oh: usize) -> Vec<u8> {
    let span = |from: usize, to: usize, i: usize| {
        let start = i * from / to;
        (start, (start + 1).max((i + 1) * from / to))
    };
    let mut out = Vec::with_capacity(ow * oh * 3);
    for oy in 0..oh {
        let (y0, y1) = span(h, oh, oy);
        for ox in 0..ow {
            let (x0, x1) = span(w, ow, ox);
            let mut sum = [0u64; 3];
            for y in y0..y1 {
                for px in rgb[(y * w + x0) * 3..(y * w + x1) * 3].as_chunks::<3>().0 {
                    for (s, v) in sum.iter_mut().zip(px) {
                        *s += u64::from(*v);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            // Rounded half up, as `Math.round(sum / n)`.
            out.extend(sum.map(|s| ((2 * s + n) / (2 * n)) as u8));
        }
    }
    out
}

/// An RGB PNG; every row uses the Sub filter, which compresses screenshots well.
pub fn encode_rgb(rgb: &[u8], width: u32, height: u32) -> Vec<u8> {
    let stride = width as usize * 3;
    let mut raw = Vec::with_capacity(height as usize * (stride + 1));
    for row in rgb.chunks_exact(stride) {
        raw.push(1);
        raw.extend((0..stride).map(|i| row[i].wrapping_sub(if i >= 3 { row[i - 3] } else { 0 })));
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw).expect("writing to memory");
    let data = encoder.finish().expect("writing to memory");

    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut png = SIGNATURE.to_vec();
    for (kind, body) in [
        (b"IHDR", header.as_slice()),
        (b"IDAT", data.as_slice()),
        (b"IEND", &[]),
    ] {
        png.extend_from_slice(&(body.len() as u32).to_be_bytes());
        png.extend_from_slice(kind);
        png.extend_from_slice(body);
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(body);
        png.extend_from_slice(&crc.sum().to_be_bytes());
    }
    png
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_what_go_writes() {
        for png in [
            include_bytes!("../tests/golden/go-rgb.png").as_slice(),
            include_bytes!("../tests/golden/go-rgba.png").as_slice(),
        ] {
            let rgb = decode_png(png).unwrap();
            assert_eq!(png_size(png).unwrap(), (64, 48));
            for (x, y) in [(0usize, 0usize), (63, 0), (5, 7), (63, 47), (31, 24)] {
                let at = (y * 64 + x) * 3;
                let want = [(x * 7) as u8, (y * 11) as u8, (x * y * 3) as u8];
                assert_eq!(rgb[at..at + 3], want, "pixel {x},{y}");
            }
        }
    }

    #[test]
    fn shrinks_to_the_longest_edge_by_averaging_the_pixels_each_output_pixel_covers() {
        // Left half black, right half white.
        let row = [0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255];
        let fit = fit_png(encode_rgb(&[row, row].concat(), 4, 2), 2.0).unwrap();
        assert_eq!((fit.width, fit.height), (2, 1));
        assert_eq!(decode_png(&fit.png).unwrap(), [0, 0, 0, 255, 255, 255]);
    }

    #[test]
    fn refuses_a_header_that_asks_for_gigabytes_before_allocating_them() {
        let mut png = SIGNATURE.to_vec();
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&70_000u32.to_be_bytes());
        png.extend_from_slice(&70_000u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        assert!(
            decode_png(&png)
                .unwrap_err()
                .starts_with("the PNG is too large")
        );
        assert!(fit_png(png, 1024.0).is_err());
    }

    #[test]
    fn refuses_what_is_not_a_png_instead_of_panicking() {
        assert_eq!(png_size(b"GIF89a").unwrap_err(), "not a PNG");
        let mut cut = encode_rgb(&[0; 12], 2, 2);
        cut.truncate(40);
        assert!(decode_png(&cut).is_err());
    }
}
