//! Guest-only AT-SPI bridge. Use the active X11 window, match its D-Bus PID,
//! and stop at the edge of the visible document. No DOM or browser data access.
use super::*;
use gio::{
    DBusCallFlags, DBusConnection, DBusConnectionFlags,
    glib::{Variant, variant::ToVariant},
};
use std::collections::{BTreeMap, HashSet};

const ACCESS: &str = "org.a11y.atspi.Accessible";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const TIME: Duration = Duration::from_secs(7);

#[derive(PartialEq, Eq, Clone, Copy)]
struct Focus {
    window: u32,
    pid: u32,
}

fn active() -> Option<Focus> {
    let number = |args: &[&str]| -> Option<u32> {
        let out = desktop("/usr/bin/xdotool").args(args).output().ok()?;
        if !out.status.success() || out.stdout.len() > 24 {
            return None;
        }
        std::str::from_utf8(&out.stdout).ok()?.trim().parse().ok()
    };
    let window = number(&["getactivewindow"])?;
    let pid = number(&["getwindowpid", &window.to_string()])?;
    (window > 0 && pid > 0).then_some(Focus { window, pid })
}

fn active_title(window: u32) -> Option<String> {
    let out = desktop("/usr/bin/xdotool")
        .args(["getwindowname", &window.to_string()])
        .output()
        .ok()?;
    let title = std::str::from_utf8(&out.stdout)
        .ok()?
        .trim_end_matches('\n');
    (out.status.success() && !title.is_empty() && title.len() <= 1024).then(|| title.to_owned())
}

fn owned(f: Focus, profile: &Path) -> bool {
    let Ok(exe) = fs::read_link(format!("/proc/{}/exe", f.pid)) else {
        return false;
    };
    if !exe.to_str().is_some_and(|s| BRAVE_EXECUTABLES.contains(&s)) {
        return false;
    }
    let mut args = Vec::new();
    if fs::File::open(format!("/proc/{}/cmdline", f.pid))
        .and_then(|file| file.take(16384).read_to_end(&mut args))
        .is_err()
    {
        return false;
    }
    let expect = format!("--user-data-dir={}", profile.display());
    args.split(|b| *b == 0 || *b == b' ')
        .any(|a| a == expect.as_bytes())
}

fn connect(address: &str) -> Option<DBusConnection> {
    if !address.starts_with("unix:") || address.len() > 512 || address.contains(';') {
        return None;
    }
    DBusConnection::for_address_sync(
        address,
        DBusConnectionFlags::AUTHENTICATION_CLIENT | DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        None::<&gio::Cancellable>,
    )
    .ok()
}
struct Bus {
    conn: DBusConnection,
    until: Instant,
}

impl Bus {
    fn call(
        &self,
        owner: &str,
        path: &str,
        iface: &str,
        method: &str,
        params: Option<Variant>,
    ) -> Option<Variant> {
        if Instant::now() >= self.until {
            return None;
        }
        let response = self
            .conn
            .call_sync(
                Some(owner),
                path,
                iface,
                method,
                params.as_ref(),
                None,
                DBusCallFlags::NONE,
                500,
                None::<&gio::Cancellable>,
            )
            .ok()?;
        response.try_child_value(0)
    }
    fn new() -> Option<Self> {
        let session = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().or_else(|| {
            let uid = fs::metadata("/proc/self").ok()?.uid();
            Some(format!("unix:path=/run/user/{uid}/bus"))
        })?;
        let mut bus = Self {
            conn: connect(&session)?,
            until: Instant::now() + TIME,
        };
        let addr = bus.call(
            "org.a11y.Bus",
            "/org/a11y/bus",
            "org.a11y.Bus",
            "GetAddress",
            None,
        )?;
        bus.conn = connect(addr.str()?)?;
        Some(bus)
    }
    fn owner_is(&self, owner: &str, pid: u32) -> bool {
        owner.starts_with(':')
            && owner.len() < 64
            && self
                .call(
                    "org.freedesktop.DBus",
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "GetConnectionUnixProcessID",
                    Some((owner,).to_variant()),
                )
                .and_then(|v| v.get::<u32>())
                == Some(pid)
    }
    fn children(&self, owner: &str, path: &str) -> Vec<(String, String)> {
        let children = self.call(owner, path, ACCESS, "GetChildren", None);
        children
            .into_iter()
            .flat_map(|v| v.iter())
            .take(320)
            .filter_map(|item| {
                let service = item.try_child_value(0)?.str()?.to_owned();
                let path = item.try_child_value(1)?.str()?.to_owned();
                (service.len() < 64 && path.len() <= 200 && path.starts_with("/org/a11y/atspi/"))
                    .then_some((service, path))
            })
            .collect()
    }
    fn state(&self, owner: &str, path: &str) -> Option<u64> {
        let data = self
            .call(owner, path, ACCESS, "GetState", None)?
            .get::<Vec<u32>>()?;
        Some(u64::from(*data.first()?) | (u64::from(*data.get(1).unwrap_or(&0)) << 32))
    }
    fn role(&self, owner: &str, path: &str) -> Option<String> {
        self.call(owner, path, ACCESS, "GetRoleName", None)?.get()
    }
    fn name(&self, owner: &str, path: &str) -> Option<String> {
        self.bounded_name(owner, path, 16_384)
    }
    fn bounded_name(&self, owner: &str, path: &str, limit: usize) -> Option<String> {
        let v = self
            .call(
                owner,
                path,
                PROPS,
                "Get",
                Some((ACCESS, "Name").to_variant()),
            )?
            .as_variant()?;
        let s = v.str()?;
        (s.len() <= limit).then(|| s.to_owned())
    }
    fn attributes(&self, owner: &str, path: &str) -> BTreeMap<String, String> {
        self.call(owner, path, ACCESS, "GetAttributes", None)
            .and_then(|v| v.get())
            .unwrap_or_default()
    }
}

pub(super) struct Node {
    pub parent: Option<usize>,
    pub role: String,
    pub name: String,
    pub tag: String,
    pub state: u64,
    pub path: String,
}
impl Node {
    pub fn flag(&self, bit: u32) -> bool {
        self.state & (1u64 << bit) != 0
    }
    pub fn shown(&self) -> bool {
        self.flag(25) && self.visible()
    }
    /// AT-SPI VISIBLE means rendered, possibly outside the viewport.
    /// Editing and activation additionally require SHOWING and ENABLED.
    pub fn visible(&self) -> bool {
        self.flag(30)
    }
    pub fn usable(&self) -> bool {
        self.shown() && self.flag(8)
    }
}

pub(super) struct Tree {
    bus: Bus,
    focus: Focus,
    owner: String,
    pub items: Vec<Node>,
}
impl Tree {
    pub fn read(profile: &Path) -> Option<Self> {
        Self::load(profile, false)
    }
    pub fn conversation(profile: &Path) -> Option<Self> {
        Self::load(profile, true)
    }
    fn load(profile: &Path, conversation: bool) -> Option<Self> {
        let f = active()?;
        if !owned(f, profile) {
            return None;
        }
        let title = active_title(f.window)?;
        let bus = Bus::new()?;
        let mut roots = Vec::new();
        for (owner, app) in bus.children(REGISTRY, ROOT) {
            if !bus.owner_is(&owner, f.pid) {
                continue;
            }
            for (name, path) in bus.children(&owner, &app) {
                if name != owner {
                    continue;
                }
                let Some(state) = bus.state(&owner, &path) else {
                    continue;
                };
                // Chromium can omit ACTIVE on a focused visible frame. Bind
                // the window to its a11y owner and require a unique exact title.
                if state & (1 << 25) != 0 && bus.name(&owner, &path).as_ref() == Some(&title) {
                    roots.push((owner.clone(), path));
                }
            }
        }
        let [(owner, root)] = roots.as_slice() else {
            return None;
        };
        let mut tree = Self {
            bus,
            focus: f,
            owner: owner.clone(),
            items: Vec::new(),
        };
        let mut stack = vec![(root.clone(), None, 0, false)];
        let mut visited = HashSet::new();
        let mut text_remaining = 2 * 1024 * 1024usize;
        while let Some((path, parent, depth, in_page)) = stack.pop() {
            if Instant::now() >= tree.bus.until || visited.len() > 1800 || depth > 48 {
                return None;
            }
            if !visited.insert(path.clone()) {
                continue;
            }
            let Some(role) = tree.bus.role(owner, &path) else {
                continue;
            };
            let state = tree.bus.state(owner, &path)?;
            let sensitive = matches!(role.as_str(), "password text" | "password" | "protected");
            let mut node = Node {
                parent,
                role,
                state,
                name: String::new(),
                tag: String::new(),
                path,
            };
            let in_page = in_page || (conversation && node.shown() && node.role == "document web");
            let inspect = node.shown() || (in_page && node.visible());
            if !sensitive && inspect {
                // Chromium may expose a multi-paragraph user turn as one
                // static node. The whole turn must fit the read-back bound.
                let limit = if in_page && node.role == "static" {
                    65_536
                } else {
                    16_384
                };
                node.name = tree
                    .bus
                    .bounded_name(owner, &node.path, limit)
                    .unwrap_or_default();
                let attrs = tree.bus.attributes(owner, &node.path);
                node.tag = attrs
                    .get("html-tag")
                    .or_else(|| attrs.get("tag"))
                    .cloned()
                    .unwrap_or_default();
                if node.name.is_empty() && node.flag(7) {
                    node.name = attrs.get("placeholder-text").cloned().unwrap_or_default();
                }
                text_remaining = text_remaining.checked_sub(node.name.len())?;
                text_remaining = text_remaining.checked_sub(node.tag.len())?;
            }
            if !sensitive
                && !matches!(
                    node.role.as_str(),
                    "table" | "tree table" | "list box" | "image" | "page tab"
                )
                && (inspect || depth < 3)
            {
                let children = tree.bus.children(owner, &node.path);
                for (service, child) in children.into_iter().rev() {
                    if service == *owner {
                        stack.push((child, Some(tree.items.len()), depth + 1, in_page));
                    }
                }
            }
            tree.items.push(node);
        }
        tree.fresh().then_some(tree)
    }
    pub fn fresh(&self) -> bool {
        Instant::now() < self.bus.until
            && active() == Some(self.focus)
            && self.bus.owner_is(&self.owner, self.focus.pid)
            && active_title(self.focus.window).as_ref() == self.items.first().map(|i| &i.name)
    }
    pub fn under(&self, mut i: usize, ancestor: usize) -> bool {
        while let Some(node) = self.items.get(i) {
            if i == ancestor {
                return true;
            }
            let Some(parent) = node.parent else {
                break;
            };
            i = parent;
        }
        false
    }
    pub fn find(&self, pred: impl Fn(usize, &Node) -> bool) -> Vec<usize> {
        self.find_visible(|i, n| n.shown() && pred(i, n))
    }
    pub fn find_visible(&self, pred: impl Fn(usize, &Node) -> bool) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter_map(|(i, n)| (n.visible() && pred(i, n)).then_some(i))
            .collect()
    }
    /// Scroll exactly one recognized offscreen editor. A scroll never gives
    /// permission to activate it. The caller must reacquire the entire view.
    pub fn reveal_editor(&self, i: usize) -> bool {
        let Some(n) = self.items.get(i) else {
            return false;
        };
        if !n.visible()
            || n.shown()
            || !n.flag(7)
            || !n.flag(8)
            || !self.fresh()
            || self.bus.state(&self.owner, &n.path) != Some(n.state)
        {
            return false;
        }
        const SCROLL_BOTTOM_EDGE: u32 = 3;
        self.bus
            .call(
                &self.owner,
                &n.path,
                "org.a11y.atspi.Component",
                "ScrollTo",
                Some((SCROLL_BOTTOM_EDGE,).to_variant()),
            )
            .and_then(|v| v.get::<bool>())
            == Some(true)
    }
    pub fn same_window(&self, other: &Self) -> bool {
        self.focus == other.focus && self.owner == other.owner
    }
    pub fn text(&self, i: usize) -> Option<String> {
        let node = self.items.get(i)?;
        if !node.shown()
            || matches!(
                node.role.as_str(),
                "password text" | "protected" | "password"
            )
        {
            return None;
        }
        let v = self.bus.call(
            &self.owner,
            &node.path,
            "org.a11y.atspi.Text",
            "GetText",
            Some((0i32, 65537i32).to_variant()),
        )?;
        let text = v.str()?;
        (text.len() <= 65536).then(|| text.to_owned())
    }
    pub fn url(&self, doc: usize) -> Option<String> {
        let path = &self.items.get(doc)?.path;
        for key in ["URI", "DocURL", "URL"] {
            if let Some(s) = self
                .bus
                .call(
                    &self.owner,
                    path,
                    "org.a11y.atspi.Document",
                    "GetAttributeValue",
                    Some((key,).to_variant()),
                )
                .and_then(|v| v.get::<String>())
                .filter(|s| !s.is_empty() && s.len() <= 512)
            {
                return Some(s);
            }
        }
        self.bus
            .call(
                &self.owner,
                path,
                "org.a11y.atspi.Document",
                "GetAttributes",
                None,
            )?
            .get::<BTreeMap<String, String>>()?
            .remove("URI")
            .filter(|s| !s.is_empty() && s.len() <= 512)
    }
    pub fn activate(&self, i: usize) -> bool {
        let Some(n) = self.items.get(i) else {
            return false;
        };
        if !self.fresh()
            || !n.usable()
            || self.bus.state(&self.owner, &n.path) != Some(n.state)
            || self.bus.name(&self.owner, &n.path).as_deref() != Some(n.name.as_str())
        {
            return false;
        }
        self.bus
            .call(
                &self.owner,
                &n.path,
                "org.a11y.atspi.Action",
                "DoAction",
                Some((0i32,).to_variant()),
            )
            .and_then(|v| v.get::<bool>())
            == Some(true)
    }
    pub fn focus(&self, i: usize) -> bool {
        let Some(n) = self.items.get(i) else {
            return false;
        };
        if !n.flag(7) || !n.usable() || !self.fresh() {
            return false;
        }
        if !n.flag(12) {
            let _ = self.bus.call(
                &self.owner,
                &n.path,
                "org.a11y.atspi.Component",
                "GrabFocus",
                None,
            );
            thread::sleep(Duration::from_millis(120));
        }
        self.fresh()
            && self
                .bus
                .state(&self.owner, &n.path)
                .is_some_and(|s| s & (1 << 12) != 0 && s & (1 << 7) != 0)
    }
    pub fn fill(&self, i: usize, value: &str) -> bool {
        let Some(n) = self.items.get(i) else {
            return false;
        };
        if !self.focus(i) || self.text(i).as_deref() != Some("") {
            return false;
        }
        let changed = self
            .bus
            .call(
                &self.owner,
                &n.path,
                "org.a11y.atspi.EditableText",
                "SetTextContents",
                Some((value,).to_variant()),
            )
            .and_then(|v| v.get::<bool>())
            == Some(true);
        thread::sleep(Duration::from_millis(100));
        if !changed && self.text(i).as_deref() == Some("") && self.focus(i) {
            // Paste once. Simulating Return for newlines would submit a partial
            // message. Never read the pre-existing guest clipboard.
            if !clipboard(value) {
                return false;
            }
            let pasted = self.focus(i) && press("ctrl+v");
            thread::sleep(Duration::from_millis(300));
            let cleared = clipboard("");
            if !pasted || !cleared {
                return false;
            }
        }
        self.fresh() && self.text(i).as_deref() == Some(value)
    }
}

pub(super) fn press(key: &'static str) -> bool {
    desktop("/usr/bin/xdotool")
        .args(["key", "--clearmodifiers", key])
        .status()
        .is_ok_and(|s| s.success())
}

fn clipboard(value: &str) -> bool {
    let Ok(mut child) = desktop("/usr/bin/xclip")
        .args(["-selection", "clipboard", "-in"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let ok = child
        .stdin
        .take()
        .is_some_and(|mut w| w.write_all(value.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && ok
}

fn chooser_matches(
    browser: Focus,
    dialog: Focus,
    save: bool,
    props: &str,
    windows: impl FnOnce() -> Option<Vec<u32>>,
) -> bool {
    if dialog.pid != browser.pid
        || dialog.window == browser.window
        || !props
            .lines()
            .any(|line| line == "_NET_WM_WINDOW_TYPE(ATOM) = _NET_WM_WINDOW_TYPE_DIALOG")
        || !props
            .lines()
            .any(|line| line == "WM_WINDOW_ROLE(STRING) = \"GtkFileChooserDialog\"")
    {
        return false;
    }
    let mut parents = props.lines().filter(|s| s.starts_with("WM_TRANSIENT_FOR"));
    let Some(parent) = parents.next() else {
        return false;
    };
    if parents.next().is_some() {
        return false;
    }
    if parent
        == format!(
            "WM_TRANSIENT_FOR(WINDOW): window id # 0x{:x}",
            browser.window
        )
    {
        return true;
    }
    // Brave can omit the transient hint for a download. Only a native save
    // dialog and the original browser frame may be visible for this PID.
    save && parent == "WM_TRANSIENT_FOR:  not found."
        && props
            .lines()
            .any(|s| s == "WM_CLASS(STRING) = \"brave\", \"Brave\"")
        && windows().is_some_and(|ids| {
            ids.len() == 2 && ids.contains(&browser.window) && ids.contains(&dialog.window)
        })
}

#[test]
fn missing_parent_is_save_only_and_requires_a_unique_pair() {
    let browser = Focus {
        window: 50,
        pid: 127,
    };
    let dialog = Focus {
        window: 51,
        pid: 127,
    };
    let props = "WM_TRANSIENT_FOR:  not found.\nWM_CLASS(STRING) = \"brave\", \"Brave\"\nWM_WINDOW_ROLE(STRING) = \"GtkFileChooserDialog\"\n_NET_WM_WINDOW_TYPE(ATOM) = _NET_WM_WINDOW_TYPE_DIALOG";
    let pair = || Some(vec![51, 50]);
    assert!(chooser_matches(browser, dialog, true, props, pair));
    assert!(!chooser_matches(browser, dialog, false, props, pair));
    assert!(!chooser_matches(
        browser,
        Focus { pid: 128, ..dialog },
        true,
        props,
        pair
    ));
    assert!(!chooser_matches(browser, dialog, true, props, || Some(
        vec![50, 51, 52]
    )));
    assert!(!chooser_matches(
        browser,
        dialog,
        true,
        &props.replace("Brave", "Other"),
        pair
    ));
    assert!(!chooser_matches(
        browser,
        dialog,
        true,
        &props.replace("GtkFileChooserDialog", "Other"),
        pair
    ));
    let parent = props.replace(":  not found.", "(WINDOW): window id # 0x32");
    assert!(chooser_matches(browser, dialog, false, &parent, || None));
    assert!(!chooser_matches(
        browser,
        dialog,
        true,
        &parent.replace("0x32", "0x33"),
        pair
    ));
}

impl Tree {
    pub fn link_target(&self, i: usize) -> Option<String> {
        let path = &self.items.get(i)?.path;
        let value = self.bus.call(
            &self.owner,
            path,
            "org.a11y.atspi.Hyperlink",
            "GetURI",
            Some((0i32,).to_variant()),
        )?;
        let s = value.str()?;
        (s.len() <= 4096).then(|| s.to_owned())
    }

    pub fn choose(&self, profile: &Path, path: &Path, host: &str, save: bool) -> bool {
        let Some(path) = path.to_str() else {
            return false;
        };
        let until = Instant::now() + Duration::from_secs(3);
        let dialog = loop {
            let Some(f) = active() else {
                return false;
            };
            if f != self.focus {
                break f;
            }
            if Instant::now() >= until {
                return false;
            }
            thread::sleep(Duration::from_millis(110));
        };
        let in_chooser = || {
            if dialog.pid != self.focus.pid || active() != Some(dialog) || !owned(dialog, profile) {
                return false;
            }
            let action = if save { "save" } else { "open" };
            if active_title(dialog.window).as_deref() != Some(&format!("{host} wants to {action}"))
            {
                return false;
            }
            let Ok(out) = desktop("/usr/bin/xprop")
                .env("LC_ALL", "C")
                .args([
                    "-id",
                    &dialog.window.to_string(),
                    "WM_TRANSIENT_FOR",
                    "_NET_WM_WINDOW_TYPE",
                    "WM_WINDOW_ROLE",
                    "WM_CLASS",
                ])
                .output()
            else {
                return false;
            };
            if !out.status.success() || out.stdout.len() > 1024 {
                return false;
            }
            let props = String::from_utf8_lossy(&out.stdout);
            chooser_matches(self.focus, dialog, save, &props, || {
                if active_title(self.focus.window).as_ref() != self.items.first().map(|n| &n.name) {
                    return None;
                }
                let out = desktop("/usr/bin/xdotool")
                    .args(["search", "--onlyvisible", "--pid", &dialog.pid.to_string()])
                    .output()
                    .ok()?;
                if !out.status.success() || out.stdout.len() > 40 {
                    return None;
                }
                std::str::from_utf8(&out.stdout)
                    .ok()?
                    .lines()
                    .map(|line| line.parse().ok())
                    .collect()
            }) && active() == Some(dialog)
        };
        thread::sleep(Duration::from_millis(200));
        if !in_chooser() || (!save && !press("ctrl+l")) {
            return false;
        }
        thread::sleep(Duration::from_millis(180));
        if !in_chooser() || !press("ctrl+a") || !clipboard(path) {
            return false;
        }
        let pasted = in_chooser() && press("ctrl+v");
        thread::sleep(Duration::from_millis(430));
        if !clipboard("") || !pasted || !in_chooser() || !press("Return") {
            return false;
        }
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(100));
            if active() == Some(self.focus) {
                return true;
            }
        }
        false
    }
}

impl Tree {
    fn extent(&self, i: usize) -> Option<(i32, i32, i32, i32)> {
        let path = &self.items.get(i)?.path;
        self.bus
            .call(
                &self.owner,
                path,
                "org.a11y.atspi.Component",
                "GetExtents",
                Some((0u32,).to_variant()),
            )?
            .get()
    }

    pub fn rendered(&self, doc: usize) -> Option<String> {
        let (left, top, width, height) = self.extent(doc)?;
        let mut text = String::new();
        for (i, n) in self.items.iter().enumerate().skip(doc + 1) {
            if !self.under(i, doc) {
                break;
            }
            if matches!(n.role.as_str(), "password text" | "password" | "protected") {
                return None;
            }
            if !n.shown()
                || !matches!(
                    n.role.as_str(),
                    "static" | "push button" | "toggle button" | "link"
                )
                || n.name.is_empty()
            {
                continue;
            }
            let Some((x, y, w, h)) = self.extent(i) else {
                continue;
            };
            if w <= 1
                || h <= 1
                || x >= left.saturating_add(width)
                || y >= top.saturating_add(height)
                || x.saturating_add(w) <= left
                || y.saturating_add(h) <= top
            {
                continue;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&n.name);
            if text.len() > 65536 {
                return None;
            }
        }
        (!rusted_types::privacy::sensitive(&text)).then_some(text)
    }

    // Capture the owned window only, never the root desktop or another tab.
    pub fn capture(&self, doc: usize, url: &str) -> Option<(Vec<u8>, u16, u16)> {
        use x11rb::{
            connection::Connection,
            image::{Image, PixelLayout},
            protocol::xproto::ConnectionExt,
        };
        if self.url(doc).as_deref() != Some(url) || !self.fresh() {
            return None;
        }
        let (conn, screen) = x11rb::connect(Some(":0")).ok()?;
        let window = self.focus.window;
        let g = conn.get_geometry(window).ok()?.reply().ok()?;
        if !(200..=2560).contains(&g.width) || !(160..=1600).contains(&g.height) {
            return None;
        }
        let (left, top, w, h) = self.extent(doc)?;
        let offset = conn
            .translate_coordinates(window, g.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        let x = left.checked_sub(i32::from(offset.dst_x))?;
        let y = top.checked_sub(i32::from(offset.dst_y))?;
        if x < 0
            || y < 0
            || w < 160
            || h < 120
            || x.checked_add(w)? > i32::from(g.width)
            || y.checked_add(h)? > i32::from(g.height)
        {
            return None;
        }
        let (pixels, visual) =
            Image::get(&conn, window, x as i16, y as i16, w as u16, h as u16).ok()?;
        if !self.fresh() || self.url(doc).as_deref() != Some(url) {
            return None;
        }
        let layout = PixelLayout::from_visual_type(
            *conn
                .setup()
                .roots
                .get(screen)?
                .allowed_depths
                .iter()
                .flat_map(|d| &d.visuals)
                .find(|v| v.visual_id == visual)?,
        )
        .ok()?;
        let image = image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
            let (r, g, b) = layout.decode(pixels.get_pixel(x as u16, y as u16));
            image::Rgb([(r >> 8) as u8, (g >> 8) as u8, (b >> 8) as u8])
        });
        let mut output = std::io::Cursor::new(Vec::new());
        image.write_to(&mut output, image::ImageFormat::Png).ok()?;
        (output.position() <= 2 * 1024 * 1024).then(|| (output.into_inner(), w as u16, h as u16))
    }

    pub fn close_preview(&self, pid: u32) -> bool {
        self.focus.pid == pid
            && self.fresh()
            && desktop("/usr/bin/xdotool")
                .args(["windowclose", &self.focus.window.to_string()])
                .status()
                .is_ok_and(|s| s.success())
    }
}
