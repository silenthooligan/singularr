//! Server ThumbHash encoder for small, straight-alpha RGBA artwork.
//! Follows Evan Wallace's ThumbHash format and the reference in tools/test_thumbhash.py.

use std::f64::consts::PI;

#[derive(Default)]
struct Channel {
    dc: f64,
    ac: Vec<f64>,
    scale: f64,
}

// The triangle of low frequencies gets narrower toward higher rows.
fn channel(samples: &[f64], width: usize, nx: usize, ny: usize) -> Channel {
    let height = samples.len() / width;
    let basis = |size: usize, frequency: usize| {
        (0..size)
            .map(|i| (PI / size as f64 * frequency as f64 * (i as f64 + 0.5)).cos())
            .collect::<Vec<_>>()
    };
    let columns: Vec<_> = (0..nx).map(|x| basis(width, x)).collect();
    let mut result = Channel::default();
    for cy in 0..ny {
        let rows = basis(height, cy);
        for (cx, column) in columns.iter().enumerate() {
            if cx * ny >= nx * (ny - cy) {
                break;
            }
            let mut value = 0.0;
            for (row, fy) in samples.chunks_exact(width).zip(&rows) {
                for (sample, fx) in row.iter().zip(column) {
                    value += sample * fx * fy;
                }
            }
            value /= samples.len() as f64;
            if cx == 0 && cy == 0 {
                result.dc = value;
            } else {
                result.scale = result.scale.max(value.abs());
                result.ac.push(value);
            }
        }
    }
    if result.scale > 0.0 {
        for value in &mut result.ac {
            *value = 0.5 + 0.5 / result.scale * *value;
        }
    }
    result
}

fn quantize(value: f64) -> u32 {
    value.round_ties_even() as u32
}

/// Encode an already resized image in row-major RGBA order. Each dimension must
/// be 1 through 100 pixels. An invalid image has no placeholder.
pub fn encode(width: usize, height: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    if !(1..=100).contains(&width)
        || !(1..=100).contains(&height)
        || rgba.len() != width * height * 4
    {
        return None;
    }

    let (pixels, _) = rgba.as_chunks::<4>();
    let mut average = [0.0; 3];
    let mut opacity = 0.0;
    for pixel in pixels {
        let alpha = f64::from(pixel[3]) / 255.0;
        for (sum, component) in average.iter_mut().zip(pixel) {
            *sum += alpha / 255.0 * f64::from(*component);
        }
        opacity += alpha;
    }
    if opacity > 0.0 {
        average = average.map(|sum| sum / opacity);
    }

    // Composite against the average so invisible color never bleeds into the tile.
    let count = width * height;
    let mut light = Vec::with_capacity(count);
    let mut yellow = Vec::with_capacity(count);
    let mut red = Vec::with_capacity(count);
    let mut alpha = Vec::with_capacity(count);
    for pixel in pixels {
        let a = f64::from(pixel[3]) / 255.0;
        let [r, g, b] = [0, 1, 2].map(|i| average[i] * (1.0 - a) + a / 255.0 * f64::from(pixel[i]));
        light.push((r + g + b) / 3.0);
        yellow.push((r + g) / 2.0 - b);
        red.push(r - g);
        alpha.push(a);
    }

    let transparent = opacity < count as f64;
    let limit: usize = if transparent { 5 } else { 7 };
    let frequencies =
        |side: usize| quantize((side * limit) as f64 / width.max(height) as f64).max(1);
    let lx = frequencies(width);
    let ly = frequencies(height);
    let l = channel(&light, width, lx.max(3) as usize, ly.max(3) as usize);
    let p = channel(&yellow, width, 3, 3);
    let q = channel(&red, width, 3, 3);
    let a = if transparent {
        channel(&alpha, width, 5, 5)
    } else {
        Channel::default()
    };

    let landscape = width > height;
    let colors = quantize(63.0 * l.dc)
        | (quantize(31.5 + 31.5 * p.dc) << 6)
        | (quantize(31.5 + 31.5 * q.dc) << 12)
        | (quantize(31.0 * l.scale) << 18)
        | (u32::from(transparent) << 23);
    let shape = (if landscape { ly } else { lx })
        | (quantize(63.0 * p.scale) << 3)
        | (quantize(63.0 * q.scale) << 9)
        | (u32::from(landscape) << 15);
    let mut bytes = Vec::with_capacity(25);
    bytes.extend_from_slice(&colors.to_le_bytes()[..3]);
    bytes.extend_from_slice(&shape.to_le_bytes()[..2]);
    if transparent {
        bytes.push((quantize(15.0 * a.dc) | (quantize(15.0 * a.scale) << 4)) as u8);
    }

    let mut values = [l, p, q, a]
        .into_iter()
        .flat_map(|c| c.ac)
        .map(|v| quantize(15.0 * v) as u8);
    while let Some(low) = values.next() {
        bytes.push(low | (values.next().unwrap_or_default() << 4));
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(w: usize, h: usize, transparent: bool) -> Vec<u8> {
        (0..w * h)
            .flat_map(|i| {
                [
                    (i * 11) as u8,
                    (i * 13) as u8,
                    (i * 17) as u8,
                    if transparent { (i * 37) as u8 } else { 255 },
                ]
            })
            .collect()
    }

    fn reference(w: usize, h: usize, rgba: &[u8], expected: &[u8]) {
        assert_eq!(encode(w, h, rgba).as_deref(), Some(expected));
    }

    // Expected bytes come from encode in tools/test_thumbhash.py.
    #[test]
    fn poster_matches_the_desktop_fixture() {
        let mut pixels = [200, 40, 40, 255].repeat(20 * 15);
        pixels.extend([40, 60, 200, 255].repeat(20 * 15));
        let poster = image::RgbaImage::from_raw(20, 30, pixels).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        poster.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let pixels = image::load_from_memory(png.get_ref()).unwrap().into_rgba8();
        // On the flat halves, cosine sums near zero straddle the rounding
        // boundary between 7 and 8. Both exact outputs below are from the
        // unmodified desktop reference, on Linux and Windows respectively.
        let linux = [
            216, 134, 2, 149, 28, 120, 120, 128, 120, 120, 135, 167, 135, 135, 103, 119, 136, 143,
            136, 247, 136,
        ];
        let windows = [
            216, 134, 2, 149, 28, 120, 120, 128, 136, 120, 136, 167, 135, 135, 103, 119, 136, 143,
            136, 247, 136,
        ];
        let bytes = encode(20, 30, pixels.as_raw()).unwrap();
        assert!(bytes == linux || bytes == windows, "{bytes:?}");
    }

    #[test]
    fn backdrop_translucent_poster_and_clear_pixel_match_the_reference() {
        reference(
            37,
            19,
            &sample(37, 19, false),
            &[
                223, 7, 2, 4, 128, 8, 215, 86, 149, 178, 105, 85, 82, 132, 82, 242, 242, 58, 148,
            ],
        );
        reference(
            13,
            21,
            &sample(13, 21, true),
            &[
                31, 8, 130, 11, 2, 7, 147, 181, 110, 8, 106, 10, 118, 102, 144, 44, 90, 204, 70,
                38, 162, 69, 5,
            ],
        );
        reference(
            1,
            1,
            &sample(1, 1, true),
            &[
                0, 8, 130, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
    }

    #[test]
    fn transparent_pixels_hide_their_rgb_components() {
        let mut pixels = sample(10, 16, true);
        let original = encode(10, 16, &pixels).unwrap();
        assert_eq!(pixels[3], 0);
        pixels[..3].copy_from_slice(&[255, 10, 90]);
        assert_eq!(encode(10, 16, &pixels).unwrap(), original);
    }

    #[test]
    fn reject_bad_dimensions_and_inexact_buffers() {
        for (w, h) in [(0, 0), (1, 0), (0, 1), (usize::MAX, 2)] {
            assert_eq!(encode(w, h, &[]), None);
        }
        for (w, h) in [(101, 1), (1, 101)] {
            assert_eq!(encode(w, h, &sample(w, h, false)), None);
        }
        assert_eq!(encode(1, 1, &[255; 3]), None);
        assert_eq!(encode(1, 1, &[255; 5]), None);
        for (w, h) in [(1, 100), (100, 1), (100, 100)] {
            let bytes = encode(w, h, &sample(w, h, false)).unwrap();
            assert_ne!(bytes[3] & 7, 0);
            assert_eq!(bytes[4] & 128 != 0, w > h);
        }
    }
}
