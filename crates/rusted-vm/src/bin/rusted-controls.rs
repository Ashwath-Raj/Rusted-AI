//! Guest-side accessibility probe. Only inspects the active process and
//! exposes enabled, visible, single-action controls. An activation is bound
//! to an observed window, process, bus owner, object, label and role.
use rusted_vm::sha256_hex;
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const ACCESS: &str = "org.a11y.atspi.Accessible";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
fn output(program: &str, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .env("DISPLAY", ":0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut buf = Vec::new();
    let read = child.stdout.take()?.take(65537).read_to_end(&mut buf);
    if read.is_err() || buf.len() > 65536 {
        let _ = child.kill();
    }
    let ok = child.wait().ok()?.success();
    (ok && buf.len() <= 65536).then(|| String::from_utf8(buf).ok())?
}
fn call(
    address: &str,
    dest: &str,
    path: &str,
    interface: &str,
    method: &str,
    extra: &[&str],
) -> Option<Value> {
    let mut args = vec![
        address,
        "--timeout=1",
        "--json=short",
        "call",
        dest,
        path,
        interface,
        method,
    ];
    args.extend_from_slice(extra);
    let raw = output("busctl", &args)?;
    serde_json::from_str::<Value>(&raw)
        .ok()?
        .get_mut("data")?
        .get_mut(0)
        .map(Value::take)
}
fn children(addr: &str, bus: &str, path: &str) -> Vec<(String, String)> {
    let Some(Value::Array(items)) = call(addr, bus, path, ACCESS, "GetChildren", &[]) else {
        return vec![];
    };
    items
        .into_iter()
        .take(100)
        .filter_map(|item| {
            let service = item[0].as_str()?;
            let object = item[1].as_str()?;
            if !service.starts_with(':')
                || service.len() > 32
                || !object.starts_with('/')
                || object.len() > 160
            {
                return None;
            }
            Some((service.into(), object.into()))
        })
        .collect()
}

#[derive(Debug, PartialEq)]
struct Focus {
    window: u32,
    pid: u32,
    title: String,
}
fn focus() -> Option<Focus> {
    let id = output("xdotool", &["getactivewindow"])?;
    let window = id.trim().parse::<u32>().ok()?;
    let pid = output("xdotool", &["getwindowpid", id.trim()])?
        .trim()
        .parse::<u32>()
        .ok()?;
    let title = output("xdotool", &["getwindowname", id.trim()])?
        .trim()
        .to_owned();
    (window > 0 && pid > 0 && !title.is_empty() && title.len() <= 512).then_some(Focus {
        window,
        pid,
        title,
    })
}
fn state_bit(state: &Value, bit: usize) -> bool {
    state[bit / 32]
        .as_u64()
        .is_some_and(|s| s & (1 << (bit % 32)) != 0)
}
fn enabled(state: &Value) -> bool {
    let mask = (1 << 8) | (1 << 25) | (1 << 30); // enabled, showing and visible
    state[0].as_u64().is_some_and(|s| s & mask == mask)
}
fn digest(f: &Focus, bus: &str, path: &str, role: &str, label: &str) -> String {
    sha256_hex(format!("{f:?}\0{bus}\0{path}\0{role}\0{label}").as_bytes())
}
fn run() -> Option<Value> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let request = match args.as_slice() {
        [] => None,
        [action, handle] if action == "activate" && handle.len() == 64 => Some(handle),
        [action, handle, _]
            if matches!(action.as_str(), "fill" | "confirm") && handle.len() == 64 =>
        {
            Some(handle)
        }
        _ => return None,
    };
    let start = Instant::now();
    let f = focus()?;
    let address = call(
        "--user",
        "org.a11y.Bus",
        "/org/a11y/bus",
        "org.a11y.Bus",
        "GetAddress",
        &[],
    )?;
    let addr = address.as_str()?;
    if !addr.starts_with("unix:") || addr.contains(';') || addr.len() > 256 {
        return None;
    }
    let addr = format!("--address={addr}");
    let mut roots = Vec::new();
    for (bus, root) in children(&addr, "org.a11y.atspi.Registry", ROOT)
        .into_iter()
        .take(32)
    {
        let owner = call(
            &addr,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            &["s", &bus],
        );
        if owner.as_ref().and_then(Value::as_u64) != Some(f.pid.into()) {
            continue;
        }
        for (service, path) in children(&addr, &bus, &root).into_iter().take(16) {
            if bus != service {
                continue;
            }
            let Some(props) = call(
                &addr,
                &bus,
                &path,
                "org.freedesktop.DBus.Properties",
                "GetAll",
                &["s", ACCESS],
            ) else {
                continue;
            };
            if props["Name"]["data"].as_str() == Some(&f.title) {
                roots.push((bus.clone(), path));
            }
        }
    }
    let [(bus, root)] = roots.as_slice() else {
        return None;
    };
    let kind = call(&addr, bus, root, ACCESS, "GetRoleName", &[])?;
    let chooser = kind == "file chooser";
    let mut field = Value::Null;
    let mut queue = VecDeque::from([(root.clone(), 0)]);
    let mut seen = HashSet::new();
    let mut controls = vec![];
    let mut labels = vec![];
    while let Some((path, depth)) = queue.pop_front() {
        if start.elapsed() > Duration::from_secs(10) || seen.len() >= 280 || controls.len() >= 96 {
            break;
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        let get = |method| call(&addr, bus, &path, ACCESS, method, &[]);
        let Some(Value::String(role)) = get("GetRoleName") else {
            continue;
        };
        // Small option lists inside dialogs can expose their items as table
        // cells. Never enumerate virtual grids or a file chooser's files.
        if role == "table"
            && kind == "dialog"
            && get("GetState").as_ref().is_some_and(enabled)
            && let Some(count) = call(
                &addr,
                bus,
                &path,
                "org.freedesktop.DBus.Properties",
                "Get",
                &["ss", ACCESS, "ChildCount"],
            )
            .and_then(|v| v["data"].as_u64())
            && (1..=64).contains(&count)
            && depth < 12
        {
            for (owner, child) in children(&addr, bus, &path) {
                if owner == *bus {
                    queue.push_back((child, depth + 1));
                }
            }
            continue;
        }
        if chooser
            && role == "text"
            && let Some(state) = get("GetState").filter(enabled)
            && state_bit(&state, 12)
            && state_bit(&state, 7)
        {
            let value = call(
                &addr,
                bus,
                &path,
                "org.a11y.atspi.Text",
                "GetText",
                &["ii", "0", "256"],
            )?;
            let text = value.as_str()?;
            if text.is_empty() || text.len() > 220 || text.chars().any(char::is_control) {
                continue;
            }
            let handle = digest(&f, bus, &path, &role, text);
            if request == Some(&handle) {
                let [action, _, file] = args.as_slice() else {
                    return None;
                };
                let absolute = std::env::current_dir().ok()?.join(file);
                let target = absolute.to_str()?;
                if file.len() > 80
                    || !file.starts_with(|c: char| c.is_ascii_alphanumeric())
                    || !file
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                    || absolute.symlink_metadata().is_ok()
                    || focus()? != f
                    || !state_bit(&get("GetState")?, 12)
                {
                    return None;
                }
                match action.as_str() {
                    "fill" if text != target => {
                        output("xdotool", &["key", "--clearmodifiers", "ctrl+a"])?;
                        if focus()? != f {
                            return None;
                        }
                        output(
                            "xdotool",
                            &["type", "--clearmodifiers", "--delay", "6", "--", target],
                        )?;
                    }
                    "confirm" if text == target => {
                        output("xdotool", &["key", "--clearmodifiers", "Return"])?;
                    }
                    _ => return None,
                }
                return Some(json!({"field":handle,"action":action}));
            }
            field = json!({"handle":handle,"value":text});
            continue;
        }
        // Never walk document or web page descendants.
        if matches!(
            role.as_str(),
            "file chooser"
                | "page tab"
                | "frame"
                | "window"
                | "dialog"
                | "alert"
                | "panel"
                | "root pane"
                | "filler"
                | "section"
                | "viewport"
                | "scroll pane"
                | "split pane"
                | "tool bar"
                | "menu bar"
                | "grouping"
                | "page tab list"
                | "option pane"
                | "layered pane"
        ) {
            if depth < 12 && queue.len() < 300 {
                for (owner, child) in children(&addr, bus, &path) {
                    if owner == *bus {
                        queue.push_back((child, depth + 1))
                    }
                }
            }
            continue;
        }
        if !matches!(
            role.as_str(),
            "push button"
                | "toggle button"
                | "menu"
                | "menu item"
                | "table cell"
                | "radio button"
                | "check box"
                | "label"
        ) {
            continue;
        }
        let Some(state) = get("GetState").filter(enabled) else {
            continue;
        };
        if role == "radio button" && state_bit(&state, 4) {
            continue;
        }
        let Some(props) = call(
            &addr,
            bus,
            &path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            &["s", ACCESS],
        ) else {
            continue;
        };
        let name = props["Name"]["data"].as_str()?.trim();
        if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
            continue;
        }
        if role == "label" {
            if labels.len() < 10 {
                labels.push(name.to_owned())
            }
            continue;
        }
        if role == "table cell" && kind == "dialog" {
            if !state_bit(&state, 22) {
                continue;
            }
            let selected = state_bit(&state, 23);
            let handle = digest(&f, bus, &path, &role, name);
            if request == Some(&handle) {
                if args.len() != 2 || selected || focus()? != f || !enabled(&get("GetState")?) {
                    return None;
                }
                return (call(
                    &addr,
                    bus,
                    &path,
                    "org.a11y.atspi.Component",
                    "GrabFocus",
                    &[],
                )? == true)
                    .then_some(json!({"selected":handle}));
            }
            controls.push(json!({"label":name,"role":role,"handle":handle,"checked":selected}));
            continue;
        }
        let Some(Value::Array(actions)) = call(
            &addr,
            bus,
            &path,
            "org.a11y.atspi.Action",
            "GetActions",
            &[],
        ) else {
            continue;
        };
        if actions.len() != 1 {
            continue;
        }
        let handle = digest(&f, bus, &path, &role, name);
        if request == Some(&handle) {
            if args.len() != 2 || focus()? != f || !enabled(&get("GetState")?) {
                return None;
            }
            // Opening a blocking dialog from a toolkit action callback can
            // stall its accessibility bus. Click the live on-screen button.
            if kind == "frame" && role == "push button" {
                let bounds = |node: &str| -> Option<[i64; 4]> {
                    serde_json::from_value(call(
                        &addr,
                        bus,
                        node,
                        "org.a11y.atspi.Component",
                        "GetExtents",
                        &["u", "0"],
                    )?)
                    .ok()
                };
                let [x, y, w, h] = bounds(&path)?;
                let [left, top, width, height] = bounds(root)?;
                if w < 2
                    || h < 2
                    || x < left.max(0)
                    || y < top.max(0)
                    || x + w > left + width
                    || y + h > top + height
                    || focus()? != f
                {
                    return None;
                }
                output(
                    "xdotool",
                    &[
                        "mousemove",
                        &(x + w / 2).to_string(),
                        &(y + h / 2).to_string(),
                        "click",
                        "1",
                    ],
                )?;
                return Some(json!({"clicked":handle}));
            }
            let success = call(
                &addr,
                bus,
                &path,
                "org.a11y.atspi.Action",
                "DoAction",
                &["i", "0"],
            )?;
            return (success.as_bool() == Some(true)).then_some(json!({"activated":handle}));
        }
        // ATSPI_STATE_IS_DEFAULT, ATSPI_STATE_FOCUSED, ATSPI_STATE_CHECKED.
        controls.push(json!({"label":name,"role":role,"handle":handle,
            "default":state_bit(&state,39),"focused":state_bit(&state,12),"checked":state_bit(&state,4)}));
    }
    if request.is_some() || focus()? != f {
        return None;
    }
    Some(
        json!({"window":format!("0x{:x}",f.window),"pid":f.pid,"controls":controls,"labels":labels,"field":field}),
    )
}
fn main() {
    match run() {
        Some(value) => println!("{value}"),
        None => std::process::exit(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hidden_or_disabled_is_not_actionable() {
        let mask = 1124075776;
        assert!(enabled(&json!([mask, 0])));
        assert!(state_bit(&json!([mask, 128]), 39));
        assert!(!state_bit(&json!([mask, 0]), 39));
        assert!(state_bit(&json!([16, 0]), 4));
        for bit in [8, 25, 30] {
            assert!(!enabled(&json!([mask & !(1 << bit), 0])))
        }
    }
    #[test]
    fn handle_binds_the_live_window_and_control() {
        let mut focus = Focus {
            window: 4,
            pid: 82,
            title: "Document".into(),
        };
        let key = |f: &Focus, path, label| digest(f, ":1.2", path, "push button", label);
        let first = key(&focus, "/1", "Do");
        assert_ne!(key(&focus, "/2", "Do"), first);
        assert_ne!(key(&focus, "/1", "Undo"), first);
        focus.window = 5;
        assert_ne!(key(&focus, "/1", "Do"), first);
    }
}
