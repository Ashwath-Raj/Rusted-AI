//! Xaw text editor. Discover the document pane and toolbar from the live
//! window tree. Resolve the save control from its rendered label.
use super::{Window, active, query, words};
use crate::discovery::{decode, encode};
use rusted_types::ImageInput;
use rusted_vm::GuestRuntimeClient;

pub(super) async fn ready(vm: &dyn GuestRuntimeClient, path: &str) -> bool {
    let Some(id) = active(vm).await else {
        return false;
    };
    let Some(p) = query(
        vm,
        "xprop",
        &["-display", ":0", "-id", &id, "WM_CLASS", "WM_COMMAND"],
    )
    .await
    else {
        return false;
    };
    p.contains("\"Xedit\"")
        && p.contains(&format!("\"{path}\""))
        && query(vm, "ps", &["-C", "xedit", "-o", "args="])
            .await
            .is_some_and(|s| s.trim() == format!("xedit -xrm *editWindow.wrap: word {path}"))
        && active(vm).await.as_ref() == Some(&id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Widget {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}
impl Widget {
    fn parse(row: &str) -> Option<Self> {
        if !row.trim_start().starts_with("0x") {
            return None;
        }
        let mut parts = row.split_whitespace().rev();
        let (x, y) = parts.next()?.strip_prefix('+')?.split_once('+')?;
        let (w, h) = parts.next()?.split_once('+')?.0.split_once('x')?;
        Some(Self {
            x: x.parse().ok()?,
            y: y.parse().ok()?,
            w: w.parse().ok()?,
            h: h.parse().ok()?,
        })
    }
    fn center(self) -> (u32, u32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

pub(super) struct Controls {
    pane: Widget,
    buttons: Vec<Widget>,
    pub strip: ImageInput,
    pub save: Option<(u32, u32)>,
}
impl Controls {
    pub async fn inspect(
        vm: &dyn GuestRuntimeClient,
        win: &Window,
        shot: &ImageInput,
    ) -> Option<Self> {
        if win.class != "Xedit" {
            return None;
        }
        let info = query(vm, "xwininfo", &["-display", ":0", "-id", &win.id, "-tree"]).await?;
        let image = decode(shot).ok()?;
        let x = u32::try_from(win.origin.0).ok()?;
        let y = u32::try_from(win.origin.1).ok()?;
        let (width, height) = win.stamp.size;
        let widgets = info
            .lines()
            .filter_map(Widget::parse)
            .filter(|w| {
                w.x >= x
                    && w.y >= y
                    && w.x.checked_add(w.w).is_some_and(|end| end <= x + width)
                    && w.y.checked_add(w.h).is_some_and(|end| end <= y + height)
            })
            .collect::<Vec<_>>();
        let pane = widgets
            .iter()
            .filter(|r| r.w > width / 2 && r.h > height / 2 && r.y > y)
            .max_by_key(|r| r.y)
            .copied()?;
        let mut buttons = widgets
            .into_iter()
            .filter(|r| r.y == y && r.w >= 20 && r.w < width / 3 && r.h >= 10 && r.h < height / 4)
            .collect::<Vec<_>>();
        buttons.sort_by_key(|r| r.x);
        if !(2..=10).contains(&buttons.len()) {
            return None;
        }
        let last = buttons.last()?;
        let w = last.x + last.w - x;
        let h = last.h;
        if x + w > image.width() || y + h > image.height() {
            return None;
        }
        let strip = image::imageops::crop_imm(&image, x, y, w, h).to_image();
        let strip = encode(image::imageops::resize(
            &strip,
            w * 4,
            h * 4,
            image::imageops::FilterType::Nearest,
        ))
        .ok()?;
        Some(Self {
            pane,
            buttons,
            strip,
            save: None,
        })
    }
    pub fn focus(&self) -> (u32, u32) {
        self.pane.center()
    }
    pub fn read(&mut self, text: &str) -> bool {
        let labels = words(text);
        if labels.len() != self.buttons.len() || labels.iter().filter(|s| *s == "save").count() != 1
        {
            return false;
        }
        self.save = labels
            .iter()
            .position(|s| s == "save")
            .map(|i| self.buttons[i].center());
        self.save.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn widget_uses_absolute_coordinates() {
        let row = "  0xabc (has no name): ()  48x24+30+0  +415+225";
        assert_eq!(Widget::parse(row).map(Widget::center), Some((439, 237)));
        assert!(Widget::parse("Root window id: 0xabc").is_none());
    }
}
