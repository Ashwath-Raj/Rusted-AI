//! Convert mixed light and dark UI surfaces to dark text on white for the
//! legacy reader. Operates entirely on the separate grayscale OCR buffer.

pub(super) fn normalize(grayscale: &mut [u8], width: usize) {
    if width == 0
        || grayscale.is_empty()
        || grayscale.len() > super::MAX_PIXELS
        || !grayscale.len().is_multiple_of(width)
    {
        return;
    }
    // Detect solid page, panel and control backgrounds as connected regions.
    // Each pixel can enter the stack once, even on noisy images.
    let mut seen = vec![false; grayscale.len()];
    let mut queue = Vec::new();
    let mut areas = Vec::new();
    for start in 0..seen.len() {
        if seen[start] {
            continue;
        }
        let bg = grayscale[start];
        queue.push(start);
        seen[start] = true;
        let (mut left, mut right, top, mut bottom) = (width, 0, start / width, 0);
        let mut count = 0;
        while let Some(offset) = queue.pop() {
            let x = offset % width;
            left = left.min(x);
            right = right.max(x);
            bottom = bottom.max(offset / width);
            count += 1;
            let mut add = |i: usize| {
                if !seen[i] && grayscale[i].abs_diff(bg) < 5 {
                    seen[i] = true;
                    queue.push(i);
                }
            };
            if x > 0 {
                add(offset - 1);
            }
            if x + 1 < width {
                add(offset + 1);
            }
            if offset >= width {
                add(offset - width);
            }
            if offset + width < grayscale.len() {
                add(offset + width);
            }
        }
        let (w, h) = (right - left + 1, bottom - top + 1);
        // Only treat sufficiently large, mostly solid rectangles as surfaces.
        if w >= 32 && h >= 16 && count * 5 >= w * h * 3 {
            areas.push((w * h, bg, left, right, top, bottom));
        }
    }
    // Smaller controls can sit inside a page or panel. Render outer regions
    // first, always comparing with the original luminance. Cap overlap work.
    areas.sort_unstable_by(|a, b| b.cmp(a));
    let old = grayscale.to_vec();
    let mut remain = old.len() * 3;
    for (size, bg, left, right, top, bottom) in areas {
        if size > remain {
            break;
        }
        remain -= size;
        for y in top..=bottom {
            for x in left..=right {
                let i = y * width + x;
                let contrast = old[i].abs_diff(bg);

                // Discard rounded corners which the legacy engine reads as glyphs.
                let corner = ((x - left).min(right - x) + (y - top).min(bottom - y)) < 7;
                grayscale[i] = if corner { 255 } else { 255 - contrast };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_polarity_preserves_text_and_removes_button_edges() {
        for (page, ink) in [(255, 0), (0, 255)] {
            let mut image = vec![page; 120 * 80];
            image[12 * 120 + 15] = ink;
            for row in &mut image.as_chunks_mut::<120>().0[25..57] {
                row[21..90].fill(ink);
                row[50..53].fill(page);
            }
            // A letter stroke belongs to the control's interior.
            image[25 * 120 + 50..25 * 120 + 53].fill(ink);
            image[56 * 120 + 50..56 * 120 + 53].fill(ink);
            normalize(&mut image, 120);
            assert_eq!(image[12 * 120 + 15], 0);
            assert_eq!(image[40 * 120 + 51], 0);
            assert_eq!(image[40 * 120 + 48], 255);
            assert_eq!(image[40 * 120 + 21], 255);
            assert_eq!(image[60 * 120 + 40], 255);
        }
    }

    #[test]
    fn malformed_or_unstructured_input_is_left_alone() {
        let sample: Vec<_> = (0u8..=255).cycle().take(6400).collect();
        for width in [0, 79, 80] {
            let mut image = sample.clone();
            normalize(&mut image, width);
            assert_eq!(image, sample);
        }
    }
}
