//! Item pictures out of the client's `UI` folder, as bitmaps a browser shows.

use anyhow::{Result, ensure};
use std::path::Path;

/// The picture of an icon number of the item tables, as a 32-bit BMP.
pub(crate) fn picture(game_dir: &Path, icon: u32) -> Result<Vec<u8>> {
    let name = format!(
        "itemicon_{}_{:04}_{:02}_{}.dxt",
        icon / 10_000_000,
        icon / 1000 % 10_000,
        icon / 10 % 100,
        icon % 10
    );
    let data = std::fs::read(game_dir.join("UI").join(name))?;
    let (width, height, rgba) = decode(&data)?;
    Ok(bitmap(width, height, &rgba))
}

/// Width, height and RGBA rows from the top of a client texture (a few icons
/// are plain 32-bit TGA files under the same extension).
fn decode(data: &[u8]) -> Result<(usize, usize, Vec<u8>)> {
    let word = |at: usize| -> Result<usize> {
        ensure!(data.len() >= at + 4, "short texture");
        Ok(u32::from_le_bytes(data[at..at + 4].try_into()?) as usize)
    };
    if data.len() > 18 && data[..3] == [0, 0, 2] && data[16] == 32 {
        let width = usize::from(u16::from_le_bytes([data[12], data[13]]));
        let height = usize::from(u16::from_le_bytes([data[14], data[15]]));
        ensure!(size_ok(width, height), "texture size");
        let pixels = &data[18..];
        ensure!(pixels.len() >= width * height * 4, "short texture");
        let top_down = data[17] & 0x20 != 0;
        let mut out = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            let row = if top_down { row } else { height - 1 - row };
            for p in pixels[row * width * 4..][..width * 4].as_chunks::<4>().0 {
                out.extend([p[2], p[1], p[0], p[3]]);
            }
        }
        return Ok((width, height, out));
    }
    // The name's length and the name, "NTF" and a version, the size, the pixel
    // format and whether smaller copies follow the picture.
    let start = word(0)?.saturating_add(4);
    ensure!(
        data.len() >= start.saturating_add(20) && data[start..start + 3] == *b"NTF",
        "not a client texture"
    );
    let (width, height, format) = (word(start + 4)?, word(start + 8)?, word(start + 12)?);
    ensure!(size_ok(width, height), "texture size");
    let pixels = &data[start + 20..];
    let mut out = vec![0; width * height * 4];
    match format {
        // 1555 and 4444, two bytes a pixel.
        25 | 26 => {
            ensure!(pixels.len() >= width * height * 2, "short texture");
            for (to, p) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(pixels.as_chunks::<2>().0)
            {
                let v = u16::from_le_bytes(*p);
                let part = |shift: u16, bits: u32| {
                    let most = (1u32 << bits) - 1;
                    ((u32::from(v >> shift) & most) * 255 / most) as u8
                };
                to.copy_from_slice(&if format == 25 {
                    [part(10, 5), part(5, 5), part(0, 5), part(15, 1)]
                } else {
                    [part(8, 4), part(4, 4), part(0, 4), part(12, 4)]
                });
            }
        }
        // DXT1 and DXT3, blocks of 4 x 4 pixels.
        0x3154_5844 | 0x3354_5844 => {
            let alpha = format == 0x3354_5844;
            let size = if alpha { 16 } else { 8 };
            ensure!(
                width.is_multiple_of(4)
                    && height.is_multiple_of(4)
                    && pixels.len() >= width * height / 16 * size,
                "short texture"
            );
            for (n, block) in pixels
                .chunks_exact(size)
                .take(width * height / 16)
                .enumerate()
            {
                let (left, top) = (n % (width / 4) * 4, n / (width / 4) * 4);
                let colours = palette(&block[size - 8..], alpha);
                for i in 0..16 {
                    let pick = block[size - 4 + i / 4] >> (i % 4 * 2) & 3;
                    let mut colour = colours[usize::from(pick)];
                    if alpha {
                        colour[3] = (block[i / 2] >> (i % 2 * 4) & 15) * 17;
                    }
                    let at = ((top + i / 4) * width + left + i % 4) * 4;
                    out[at..at + 4].copy_from_slice(&colour);
                }
            }
        }
        _ => anyhow::bail!("unknown texture format {format}"),
    }
    Ok((width, height, out))
}

fn size_ok(width: usize, height: usize) -> bool {
    (1..=1024).contains(&width) && (1..=1024).contains(&height)
}

/// The four colours of a DXT block.
fn palette(block: &[u8], four: bool) -> [[u8; 4]; 4] {
    let raw = [
        u16::from_le_bytes([block[0], block[1]]),
        u16::from_le_bytes([block[2], block[3]]),
    ];
    let [a, b] = raw.map(|v| {
        let part = |shift: u16, most: u32| (u32::from(v >> shift) & most) * 255 / most;
        [part(11, 31), part(5, 63), part(0, 31)]
    });
    let mix = |x: u32, y: u32| {
        let c = |i: usize| ((a[i] * x + b[i] * y) / (x + y)) as u8;
        [c(0), c(1), c(2), 255]
    };
    if four || raw[0] > raw[1] {
        [mix(1, 0), mix(0, 1), mix(2, 1), mix(1, 2)]
    } else {
        [mix(1, 0), mix(0, 1), mix(1, 1), [0; 4]]
    }
}

/// A BMP with an alpha channel (version 4 header, rows from the top).
fn bitmap(width: usize, height: usize, rgba: &[u8]) -> Vec<u8> {
    const HEADERS: u32 = 14 + 108;
    let size = rgba.len() as u32;
    let mut out = Vec::with_capacity(rgba.len() + HEADERS as usize);
    out.extend(b"BM");
    for v in [HEADERS + size, 0, HEADERS, 108, width as u32] {
        out.extend(v.to_le_bytes());
    }
    out.extend((-(height as i32)).to_le_bytes());
    out.extend([1, 0, 32, 0]);
    // Bit fields, the data's size, resolution and palette.
    for v in [3, size, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    // Red, green, blue and alpha masks of the pixels as they are, then sRGB.
    for v in [0xFFu32, 0xFF00, 0xFF_0000, 0xFF00_0000, 0x7352_4742] {
        out.extend(v.to_le_bytes());
    }
    out.resize(HEADERS as usize, 0);
    out.extend(rgba);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture(format: u32, pixels: &[u8]) -> Vec<u8> {
        let mut data = vec![2, 0, 0, 0, b'a', b'b'];
        data.extend(b"NTF\x03");
        for v in [4, 4, format, 0] {
            data.extend(v.to_le_bytes());
        }
        data.extend(pixels);
        data
    }

    #[test]
    fn every_pixel_format_of_the_icons_is_read() {
        let first = |format, pixels: &[u8]| {
            let (w, h, rgba) = decode(&texture(format, pixels)).unwrap();
            assert_eq!((w, h, rgba.len()), (4, 4, 64));
            [rgba[0], rgba[1], rgba[2], rgba[3]]
        };
        assert_eq!(first(25, &[0x00, 0xFC].repeat(16)), [255, 0, 0, 255]);
        assert_eq!(first(26, &[0xF0, 0x80].repeat(16)), [0, 255, 0, 136]);
        // Blue in the first colour, picked everywhere.
        let blue = [0x1F, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(first(0x3154_5844, &blue), [0, 0, 255, 255]);
        let half = [[0x88; 8], blue].concat();
        assert_eq!(first(0x3354_5844, &half), [0, 0, 255, 136]);
        assert!(decode(&texture(25, &[0; 8])).is_err(), "too short");
        assert!(decode(b"\xFF\xFF\xFF\xFFx").is_err());
    }

    #[test]
    fn an_icon_of_the_client_becomes_a_bitmap() {
        let game = reko_common::game_dir();
        if !game.join("UI/itemicon_1_8031_00_0.dxt").exists() {
            return;
        }
        let bmp = picture(&game, 18_031_000).unwrap();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(bmp.len(), 122 + 64 * 64 * 4);
        assert!(picture(&game, 99_999_999).is_err());
    }
}
