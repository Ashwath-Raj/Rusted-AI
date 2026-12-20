//! Discover text groups in the current application header. Read their labels
//! from pixels with the same model. No application-specific accelerators.
use super::{geometry, intent, query, words};
use crate::discovery::encode;
use image::{RgbImage, imageops};
use rusted_types::{ImageInput, learning::MenuItem};

/// Advertise only the freshly measured point. The controller still validates
/// the model's actual arguments against the row before policy evaluation.
pub(super) fn click_definition(
    tool: &rusted_types::ToolDefinition,
    x: u32,
    y: u32,
) -> rusted_types::ToolDefinition {
    let mut scoped = tool.clone();
    scoped.parameters_schema = serde_json::json!({
        "type":"object",
        "properties":{
            "x":{"type":"integer","enum":[x]},
            "y":{"type":"integer","enum":[y]},
            "button":{"type":"string","enum":["left"]}
        },
        "required":["x","y"],
        "additionalProperties":false
    });
    scoped
}

pub(super) struct Row {
    y: u32,
    spans: Vec<(u32, u32)>,
    pub strip: ImageInput,
    pub selected: Option<MenuItem>,
}

impl Row {
    // X11 menus are often override-redirect windows. Check the topmost
    // guest surfaces without trusting a window title or retaining it.
    pub async fn visible_for(&self, vm: &dyn rusted_vm::GuestRuntimeClient, pid: u32) -> bool {
        let Some((x, y)) = self.point() else {
            return false;
        };
        let Some(tree) = query(vm, "xwininfo", &["-display", ":0", "-root", "-children"]).await
        else {
            return false;
        };
        for id in tree
            .lines()
            .filter_map(|line| line.split_whitespace().next()?.strip_prefix("0x"))
            .filter_map(|hex| u32::from_str_radix(hex, 16).ok())
            .take(4)
        {
            let id = format!("0x{id:x}");
            let Some(props) = query(
                vm,
                "xprop",
                &[
                    "-display",
                    ":0",
                    "-id",
                    &id,
                    "_NET_WM_WINDOW_TYPE",
                    "_NET_WM_PID",
                ],
            )
            .await
            else {
                continue;
            };
            if !props.lines().any(|l| {
                matches!(
                    l.split_once(" = ").map(|(_, v)| v),
                    Some("_NET_WM_WINDOW_TYPE_POPUP_MENU" | "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU")
                )
            }) || !props
                .lines()
                .any(|l| l == format!("_NET_WM_PID(CARDINAL) = {pid}"))
            {
                continue;
            }
            if let Some(stats) =
                query(vm, "xwininfo", &["-display", ":0", "-id", &id, "-stats"]).await
                && popup_at(&stats, x, y)
            {
                return true;
            }
        }
        false
    }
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

fn popup_at(stats: &str, x: u32, y: u32) -> bool {
    let (Some(left), Some(top), Some(width), Some(height)) = (
        geometry(stats, "Absolute upper-left X:"),
        geometry(stats, "Absolute upper-left Y:"),
        geometry(stats, "Width:"),
        geometry(stats, "Height:"),
    ) else {
        return false;
    };
    stats.lines().any(|l| l.trim() == "Map State: IsViewable")
        && width > 12
        && height > 15
        && (left..left.saturating_add(width)).contains(&(x as i32))
        && top.abs_diff(y as i32) <= 40
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn click_schema_tracks_current_menu_position() {
        let tool =
            rusted_types::ToolDefinition::new("guest_gui_click", "Click.", serde_json::json!({}));
        for (x, y) in [(151, 71), (251, 40)] {
            let scoped = click_definition(&tool, x, y);
            let props = &scoped.parameters_schema["properties"];
            assert_eq!(props["x"]["enum"], serde_json::json!([x]));
            assert_eq!(props["y"]["enum"], serde_json::json!([y]));
            assert_eq!(props["button"]["enum"], serde_json::json!(["left"]));
        }
    }

    #[test]
    fn popup_must_be_mapped_at_the_selected_heading() {
        let stats = "Absolute upper-left X: 32\nAbsolute upper-left Y: 55\nWidth: 200\nHeight: 90\nMap State: IsViewable";
        assert!(popup_at(stats, 62, 45));
        assert!(!popup_at(stats, 240, 45));
        assert!(!popup_at(stats, 62, 120));
        assert!(!popup_at(
            &stats.replace("IsViewable", "IsUnMapped"),
            62,
            45
        ));
    }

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
