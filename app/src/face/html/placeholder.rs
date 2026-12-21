//! The viewer has no script. Use the average color in the ThumbHash
//! header as a solid tile under the image without fetching another asset.

/// Count the coefficients in the encoder's triangular grid, excluding the mean.
fn coefficients(width: usize, height: usize) -> usize {
    (1..=height)
        .map(|row| (row * width).div_ceil(height))
        .sum::<usize>()
        - 1
}

fn average(text: &str) -> Option<[u8; 4]> {
    if !(24..=36).contains(&text.len()) {
        return None;
    }
    let hash = singularr_platform::smtp::decode_base64(text)?;
    let [one, two, three, four, five, tail @ ..] = hash.as_slice() else {
        return None;
    };
    let colors = u32::from_le_bytes([*one, *two, *three, 0]);
    let shape = u16::from_le_bytes([*four, *five]);
    let alpha = colors & (1 << 23) != 0;
    let long = if alpha { 5 } else { 7 };
    let short = usize::from(shape & 7);
    if !(1..=long).contains(&short) {
        return None;
    }
    // Retain the plain fallback for a truncated or inconsistent hash.
    let luma = coefficients(short.max(3), long);
    let chroma = 2 * coefficients(3, 3);
    let (opacity, extra, bytes) = if alpha {
        let (&header, bytes) = tail.split_first()?;
        ((header & 15) * 17, coefficients(5, 5), bytes)
    } else {
        (255, 0, tail)
    };
    let count = luma + chroma + extra;
    if count.div_ceil(2) != bytes.len() || (count % 2 == 1 && *bytes.last()? > 15) {
        return None;
    }
    let light = f64::from(colors & 63) / 63.0;
    let yellow = f64::from((colors >> 6) & 63) / 31.5 - 1.0;
    let red = f64::from((colors >> 12) & 63) / 31.5 - 1.0;
    let b = light - 2.0 * yellow / 3.0;
    let r = (3.0 * light - b + red) / 2.0;
    let g = r - red;
    let color = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some([color(r), color(g), color(b), opacity])
}

pub(super) fn under(image: String, class: &str, hash: Option<&str>) -> String {
    let Some((text, [r, g, b, a])) = hash.and_then(|text| average(text).map(|color| (text, color)))
    else {
        return image;
    };
    let image = image.replacen(&format!("class=\"{class}\""), "class=\"rq-loaded\"", 1);
    format!(
        r##"<span class="{class} rq-preview" data-thumbhash="{}"><svg aria-hidden="true" viewBox="0 0 1 1" preserveAspectRatio="none"><rect width="1" height="1" fill="#{r:02x}{g:02x}{b:02x}{a:02x}"/></svg>{image}</span>"##,
        super::esc(text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solid_tiles_use_the_stored_color_and_reject_shortened_hashes() {
        for (width, height) in [(1, 9), (2, 3), (3, 2), (9, 1), (3, 3)] {
            for alpha in [255, 136] {
                let color = [18, 80, 123, alpha];
                let mut bytes = crate::metadata::thumbhash::encode(
                    width,
                    height,
                    &color.repeat(width * height),
                )
                .unwrap();
                let sample = average(&singularr_platform::smtp::base64(&bytes)).unwrap();
                assert_eq!(sample[3], alpha);
                for (actual, expected) in sample.into_iter().zip(color) {
                    assert!(actual.abs_diff(expected) <= 5);
                }
                bytes.pop();
                assert!(average(&singularr_platform::smtp::base64(&bytes)).is_none());
            }
        }
    }
}
