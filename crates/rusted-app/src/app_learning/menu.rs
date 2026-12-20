//! Discover text groups in the current application header. Read their labels
//! from pixels with the same model. No application-specific accelerators.
use super::{intent, words};
use crate::discovery::encode;
use image::{RgbImage, imageops};
use rusted_types::{ImageInput, learning::MenuItem};

pub(super) struct Row {
    y: u32,
    spans: Vec<(u32, u32)>,
    pub strip: ImageInput,
    pub selected: Option<MenuItem>,
}

impl Row {
    pub fn preview(&self, image: &ImageInput) -> Option<ImageInput> {
        let (x, y) = self.point()?;
        let frame = crate::discovery::decode(image).ok()?;
        let left = x.saturating_sub(96);
        let top = y.saturating_sub(13);
        let region = imageops::crop_imm(
            &frame,
            left,
            top,
            (frame.width() - left).min(440),
            (frame.height() - top).min(260),
        )
        .to_image();
        encode(region).ok()
    }

    pub fn candidate(&self, image: &ImageInput, item: &MenuItem) -> Option<ImageInput> {
        if item.count != self.count() {
            return None;
        }
        let (left, right) = *self.spans.get(item.index)?;
        let frame = crate::discovery::decode(image).ok()?;
        let x = left.saturating_sub(5);
        let y = self.y.saturating_sub(12);
        let part = imageops::crop_imm(
            &frame,
            x,
            y,
            (right + 6).min(frame.width()) - x,
            (self.y + 13).min(frame.height()) - y,
        )
        .to_image();
        encode(imageops::resize(
            &part,
            part.width() * 4,
            part.height() * 4,
            imageops::FilterType::Triangle,
        ))
        .ok()
    }

    pub fn detect(frame: &RgbImage, x: u32, y: u32, w: u32, h: u32) -> Option<Self> {
        if x.checked_add(w)? > frame.width()
            || y.checked_add(h)? > frame.height()
            || w < 80
            || h < 48
        {
            return None;
        }
        let contrast = |a: u32, b: u32| {
            let color = frame.get_pixel(x + a, y + b).0;
            let bg = frame.get_pixel(x + w - 4, y + b).0;
            color.into_iter().zip(bg).any(|(c, b)| c.abs_diff(b) > 65)
        };
        let mut first = None;
        let mut last = 0;
        for b in 1..48 {
            if (2..w - 4).filter(|a| contrast(*a, b)).take(4).count() >= 4 {
                first.get_or_insert(b);
                last = b;
            } else if first.is_some() && b > last + 2 {
                break;
            }
        }
        let first = first?;
        if !(6..=28).contains(&(last - first + 1)) {
            return None;
        }
        let mut spans: Vec<(u32, u32)> = Vec::new();
        for a in 2..w - 4 {
            if !(first..=last).any(|b| contrast(a, b)) {
                continue;
            }
            if let Some((_, end)) = spans.last_mut()
                && x + a <= *end + 10
            {
                *end = x + a;
            } else {
                spans.push((x + a, x + a));
            }
        }
        if !(2..=16).contains(&spans.len()) || spans.iter().any(|(l, r)| r - l < 5 || r - l > 210) {
            return None;
        }
        let width = (spans.last()?.1 - x + 12).min(w);
        let start = first.saturating_sub(6);
        let pixels =
            imageops::crop_imm(frame, x, y + start, width, (last + 7).min(h) - start).to_image();
        let strip = encode(imageops::resize(
            &pixels,
            pixels.width() * 2,
            pixels.height() * 2,
            imageops::FilterType::Triangle,
        ))
        .ok()?;
        Some(Self {
            y: y + (first + last) / 2,
            spans,
            strip,
            selected: None,
        })
    }

    pub fn count(&self) -> usize {
        self.spans.len()
    }

    pub fn read(&mut self, goal: &str, labels: &str) -> Result<(), String> {
        let goal = format!(" {} ", words(goal));
        let mut names = labels
            .split(['|', ',', '\n'])
            .map(words)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if names.len() == 1 {
            names = names[0].split_whitespace().map(str::to_owned).collect();
        }
        if names.len() != self.count() {
            return Err("Menu text does not agree with the visual groups".into());
        }
        let mut matching = names
            .iter()
            .enumerate()
            .filter(|(_, name)| name.len() >= 2 && goal.contains(&format!(" {name} menu ")));
        let (index, label) = matching.next().ok_or("No matching visible menu label")?;
        if matching.next().is_some() {
            return Err("Ambiguous menu target".into());
        }
        self.selected = Some(MenuItem {
            index,
            count: self.count(),
            digest: intent(label),
        });
        Ok(())
    }

    pub fn point(&self) -> Option<(u32, u32)> {
        let (left, right) = self.spans.get(self.selected.as_ref()?.index)?;
        Some(((left + right) / 2, self.y))
    }

    pub fn expanded(&self, before: &RgbImage, after: &RgbImage) -> bool {
        let Some((x, y)) = self.point() else {
            return false;
        };
        if before.dimensions() != after.dimensions() {
            return false;
        }
        let changed = |a, b| {
            before
                .get_pixel(a, b)
                .0
                .into_iter()
                .zip(after.get_pixel(a, b).0)
                .any(|(v, w)| v.abs_diff(w) > 20)
        };
        let band = |b| {
            (x.saturating_sub(8)..(x + 100).min(after.width()))
                .filter(|&a| changed(a, b))
                .count()
        };
        (y.saturating_sub(7)..(y + 12).min(after.height()))
            .map(band)
            .sum::<usize>()
            > 10
            && (y + 15..(y + 225).min(after.height()))
                .filter(|&b| band(b) > 4)
                .count()
                > 12
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn menu_is_measured_afresh_and_needs_a_visible_dropdown() -> Result<(), String> {
        let mut frame = RgbImage::from_pixel(300, 180, Rgb([250, 250, 250]));
        for start in [32, 74, 120] {
            for x in start..start + 18 {
                for y in 28..40 {
                    frame.put_pixel(x, y, Rgb([0, 0, 0]));
                }
            }
        }
        let mut row = Row::detect(&frame, 20, 20, 250, 130).ok_or("missing row")?;
        assert_eq!(row.count(), 3);
        assert!(row.read("Show the edit menu", "View|Edit").is_err());
        assert!(row.read("Show the edit menu", "View|Edit|Edit").is_err());
        row.read("Open View and show the edit menu", "View|Edit|Zoom")?;
        assert_eq!(row.point(), Some((82, 33)));
        let item = row.selected.as_ref().ok_or("missing selection")?;
        assert!(row.candidate(&encode(frame.clone())?, item).is_some());
        assert!(!row.expanded(&frame, &frame));
        let mut after = frame.clone();
        for x in 70..165 {
            for y in 26..128 {
                after.put_pixel(x, y, Rgb([100, 100, 100]));
            }
        }
        assert!(row.expanded(&frame, &after));
        row.read("Show the edit menu", "Edit|View|Zoom")?;
        assert_eq!(row.point(), Some((40, 33)));
        Ok(())
    }
}
