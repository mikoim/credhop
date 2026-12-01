//! The ring the tray shows for how much is left, and the PNG that menu items take.

use crate::usage::{Level, level};

type Rgb = [u8; 3];

const RED: Rgb = [0xe0, 0x1b, 0x24];
const YELLOW: Rgb = [0xf6, 0xd3, 0x2d];
const GREEN: Rgb = [0x33, 0xd1, 0x7a];
const GREY: Rgb = [0x9a, 0x99, 0x96];
/// How opaque the used-up part of a ring is.
const TRACK_ALPHA: f32 = 0.45;

/// A `size` × `size` ring of `left` percent as RGBA rows: clockwise from the
/// top, the part left in the color of its level, the rest faint grey. All
/// grey when `left` is unknown.
pub fn ring(left: Option<u8>, size: u32) -> Vec<u8> {
    let mut rgba = vec![0; (size * size * 4) as usize];
    let unit = size as f32 / 22.0;
    let center = size as f32 / 2.0;
    let outer = center - unit;
    let inner = outer - 4.0 * unit;
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (x as f32 + 0.5 - center, y as f32 + 0.5 - center);
            let radius = dx.hypot(dy);
            // How much of the pixel the ring covers, which smooths its edges.
            let coverage =
                (outer - radius + 0.5).clamp(0.0, 1.0) * (radius - inner + 0.5).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            let degrees = (dx.atan2(-dy).to_degrees() + 360.0) % 360.0;
            let (rgb, alpha) = match left {
                Some(left) if left >= 100 || degrees < f32::from(left) * 3.6 => {
                    (color(left), coverage)
                }
                Some(_) => (GREY, coverage * TRACK_ALPHA),
                None => (GREY, coverage),
            };
            let i = ((y * size + x) * 4) as usize;
            rgba[i..i + 3].copy_from_slice(&rgb);
            rgba[i + 3] = (alpha * 255.0) as u8;
        }
    }
    rgba
}

fn color(left: u8) -> Rgb {
    match level(i64::from(left)) {
        Level::Low => RED,
        Level::Medium => YELLOW,
        Level::High => GREEN,
    }
}

/// RGBA pixels as the ARGB32 a StatusNotifierItem icon takes.
pub fn argb(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, a]| [a, r, g, b])
        .collect()
}

/// A PNG of `width` × `height` RGBA pixels, stored without compression.
pub fn png(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    // Each row starts with filter type 0 (none).
    let mut raw = Vec::with_capacity(rgba.len() + height as usize);
    for row in rgba.chunks_exact(width as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    // A zlib stream of stored deflate blocks, which hold up to 65535 bytes each.
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    // 8 bits per channel, RGBA, deflate, adaptive filtering, no interlace.
    header.extend_from_slice(&[8, 6, 0, 0, 0]);

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    png
}

/// Appends a PNG chunk: length, type, data and the CRC of type and data.
fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend_from_slice(kind);
    png.extend_from_slice(data);
    let crc = crc32(&png[start..]);
    png.extend_from_slice(&crc.to_be_bytes());
}

/// The CRC-32 (ISO-HDLC) that PNG chunks end with.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// The Adler-32 checksum that a zlib stream ends with.
fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The RGBA pixel at `x`, `y` of a ring of `size`.
    fn pixel(rgba: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn rings_fill_clockwise_from_the_top() {
        let ring = ring(Some(50), 22);
        assert_eq!(ring.len(), 22 * 22 * 4);
        assert_eq!(pixel(&ring, 22, 19, 11), [0x33, 0xd1, 0x7a, 255]); // right: left
        assert_eq!(pixel(&ring, 22, 3, 11), [0x9a, 0x99, 0x96, 114]); // left: used up
        assert_eq!(pixel(&ring, 22, 11, 11), [0, 0, 0, 0]); // the hole
    }

    #[test]
    fn rings_take_the_color_of_their_level() {
        // At about 18 degrees from the top.
        assert_eq!(
            pixel(&ring(Some(10), 22), 22, 13, 3),
            [0xe0, 0x1b, 0x24, 255]
        );
        assert_eq!(
            pixel(&ring(Some(30), 22), 22, 13, 3),
            [0xf6, 0xd3, 0x2d, 255]
        );
        assert_eq!(
            pixel(&ring(Some(0), 22), 22, 13, 3),
            [0x9a, 0x99, 0x96, 114]
        );
        assert_eq!(
            pixel(&ring(Some(100), 22), 22, 3, 11),
            [0x33, 0xd1, 0x7a, 255]
        );
    }

    #[test]
    fn unknown_rings_are_grey() {
        let ring = ring(None, 44);
        assert_eq!(ring.len(), 44 * 44 * 4);
        assert_eq!(pixel(&ring, 44, 38, 22), [0x9a, 0x99, 0x96, 255]);
    }

    #[test]
    fn argb_moves_alpha_first() {
        assert_eq!(argb(&[1, 2, 3, 4, 5, 6, 7, 8]), [4, 1, 2, 3, 8, 5, 6, 7]);
    }

    #[test]
    fn crc32_matches_the_standard_check_values() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b"IEND"), 0xae42_6082);
    }

    #[test]
    fn png_stores_the_pixels_uncompressed() {
        let header = [0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0];
        // zlib header, one final stored block of 5 bytes, filter 0, the pixel, adler32.
        let data = [
            0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff, 0x00, 0xff, 0x00, 0x00, 0xff, 0x05, 0x00,
            0x01, 0xff,
        ];
        let chunks: [(&[u8], &[u8]); 3] = [(b"IHDR", &header), (b"IDAT", &data), (b"IEND", &[])];
        let mut want = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, body) in chunks {
            want.extend_from_slice(&(body.len() as u32).to_be_bytes());
            let start = want.len();
            want.extend_from_slice(kind);
            want.extend_from_slice(body);
            let crc = crc32(&want[start..]);
            want.extend_from_slice(&crc.to_be_bytes());
        }

        assert_eq!(png(&[0xff, 0x00, 0x00, 0xff], 1, 1), want);
    }

    #[test]
    fn png_splits_long_data_into_stored_blocks() {
        // 128 rows of a filter byte and 512 bytes: 65664 bytes, one block too many.
        let png = png(&vec![0; 128 * 128 * 4], 128, 128);
        let data = &png[41..]; // after the signature, IHDR and the IDAT length and type
        assert_eq!(data[2..7], [0x00, 0xff, 0xff, 0x00, 0x00]);
        let second = 7 + 65_535;
        assert_eq!(data[second..second + 5], [0x01, 0x81, 0x00, 0x7e, 0xff]);
    }
}
