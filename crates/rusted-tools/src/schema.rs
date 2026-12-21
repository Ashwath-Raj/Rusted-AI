//! Typed, bounded guest tool request schemas and argument validation.
//!
//! All untrusted model proposals must first be authorized by `rusted-policy` into
//! an [`AuthorizedToolCall`] before [`GuestToolRequest::from_authorized_call`]
//! parses and validates them.

use crate::error::ToolError;
use rusted_policy::AuthorizedToolCall;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// Default maximum screenshot payload size in bytes (8 MiB).
pub const DEFAULT_MAX_SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;
/// Hard ceiling for screenshot payload size in bytes (16 MiB).
pub const MAX_SCREENSHOT_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum guest file read size in bytes (256 KiB).
pub const DEFAULT_MAX_FS_READ_BYTES: usize = 256 * 1024;
/// Hard ceiling for guest file read size in bytes (4 MiB).
pub const MAX_FS_READ_BYTES: usize = 4 * 1024 * 1024;

/// Hard ceiling for guest file write payload size in bytes (4 MiB).
pub const MAX_FS_WRITE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum length of a guest shell executable name in bytes.
pub const MAX_SHELL_COMMAND_LEN: usize = 4_096;
/// Maximum length of a single guest shell argument in bytes.
pub const MAX_SHELL_ARG_LEN: usize = 512;
/// Maximum number of discrete arguments accepted by `guest_shell`.
pub const MAX_SHELL_ARGS: usize = 64;
/// Maximum combined stdout/stderr bytes retained per stream from `guest_shell` (256 KiB).
pub const MAX_SHELL_OUTPUT_BYTES: usize = 256 * 1024;

/// Maximum text length for `GuiAction::TypeText` in bytes.
pub const MAX_GUI_TEXT_LEN: usize = 2_048;
/// Maximum key name length for `GuiAction::KeyPress` in bytes.
pub const MAX_GUI_KEY_LEN: usize = 64;
/// Maximum permitted GUI coordinate or scroll delta magnitude.
pub const MAX_GUI_COORD: i32 = 32_767;

/// Default maximum response size for `guest_network_request` (512 KiB).
pub const DEFAULT_MAX_NETWORK_RESPONSE_BYTES: usize = 512 * 1024;
/// Hard ceiling for `guest_network_request` response size (2 MiB).
pub const MAX_NETWORK_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Default tool execution deadline in seconds.
pub const DEFAULT_TOOL_TIMEOUT_SECS: u64 = 30;
/// Hard ceiling for tool execution deadline in seconds.
pub const MAX_TOOL_TIMEOUT_SECS: u64 = 300;

/// Maximum length of a relative path in bytes.
pub const MAX_PATH_LEN: usize = 1_024;
/// Maximum length of an HTTPS URL in bytes.
pub const MAX_URL_LEN: usize = 2_048;
/// Maximum length of a guest browser image-search query in bytes.
pub const MAX_SEARCH_QUERY_LEN: usize = 512;

/// Shell interpreters and privilege-escalation binaries disallowed as `guest_shell` executables.
const DISALLOWED_SHELL_BINARIES: &[&str] = &[
    "sh", "bash", "zsh", "dash", "fish", "ksh", "csh", "tcsh", "pwsh", "cmd", "eval", "exec", "su",
    "sudo", "doas", "pkexec",
];

/// Shell metacharacters forbidden in `guest_shell` executable names.
const SHELL_META_CHARS: &[char] = &[
    ';', '|', '&', '$', '`', '>', '<', '(', ')', '{', '}', '\n', '\r', '\'', '"', '*', '?', '~',
];

/// UTF-8 string bounded to at most `MAX` bytes and free of NUL bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BoundedString<const MAX: usize>(String);

impl<const MAX: usize> BoundedString<MAX> {
    /// Creates a new [`BoundedString`] if `value` is within `MAX` bytes and contains no NUL bytes.
    pub fn new(value: impl Into<String>) -> Result<Self, ToolError> {
        let raw = value.into();
        if raw.contains('\0') {
            return Err(ToolError::Validation {
                field: "bounded_string".to_string(),
                reason: "string must not contain NUL bytes".to_string(),
            });
        }
        if raw.len() > MAX {
            return Err(ToolError::Validation {
                field: "bounded_string".to_string(),
                reason: format!("string length {} exceeds maximum of {MAX} bytes", raw.len()),
            });
        }
        Ok(Self(raw))
    }

    /// Returns the underlying string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<const MAX: usize> TryFrom<String> for BoundedString<MAX> {
    type Error = ToolError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl<const MAX: usize> From<BoundedString<MAX>> for String {
    fn from(value: BoundedString<MAX>) -> Self {
        value.0
    }
}

impl<const MAX: usize> fmt::Display for BoundedString<MAX> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validates a relative path, rejecting empty strings, NUL bytes, leading `/`, backslashes, and `..`.
fn validate_relative_path(raw: &str, field: &str) -> Result<String, ToolError> {
    if raw.trim().is_empty() {
        return Err(ToolError::Validation {
            field: field.to_string(),
            reason: "path must not be empty".to_string(),
        });
    }
    if raw.len() > MAX_PATH_LEN {
        return Err(ToolError::Validation {
            field: field.to_string(),
            reason: format!(
                "path length {} exceeds limit of {MAX_PATH_LEN} bytes",
                raw.len()
            ),
        });
    }
    if raw.contains('\0') {
        return Err(ToolError::Validation {
            field: field.to_string(),
            reason: "path must not contain NUL bytes".to_string(),
        });
    }
    if raw.starts_with('/') {
        return Err(ToolError::Validation {
            field: field.to_string(),
            reason: "absolute paths are forbidden; path must be relative".to_string(),
        });
    }
    if raw.contains('\\') {
        return Err(ToolError::Validation {
            field: field.to_string(),
            reason: "backslashes are forbidden in relative paths".to_string(),
        });
    }

    let mut normalized_parts = Vec::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(ToolError::Validation {
                field: field.to_string(),
                reason: "path traversal ('..') is forbidden".to_string(),
            });
        }
        normalized_parts.push(segment);
    }

    if normalized_parts.is_empty() {
        return Err(ToolError::Validation {
            field: field.to_string(),
            reason: "path must name at least one relative segment".to_string(),
        });
    }

    Ok(normalized_parts.join("/"))
}

/// Normalized relative path inside the guest task workspace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GuestRelativePath(String);

impl GuestRelativePath {
    /// Parses and validates a guest-relative path.
    pub fn new(raw: impl Into<String>) -> Result<Self, ToolError> {
        let raw = raw.into();
        let normalized = validate_relative_path(&raw, "guest_path")?;
        Ok(Self(normalized))
    }

    /// Returns the normalized relative path string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for GuestRelativePath {
    type Error = ToolError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<GuestRelativePath> for String {
    fn from(value: GuestRelativePath) -> Self {
        value.0
    }
}

impl fmt::Display for GuestRelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Normalized relative path inside an explicitly granted host workspace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WorkspaceRelativePath(String);

impl WorkspaceRelativePath {
    /// Parses and validates a workspace-relative path.
    pub fn new(raw: impl Into<String>) -> Result<Self, ToolError> {
        let raw = raw.into();
        let normalized = validate_relative_path(&raw, "workspace_path")?;
        Ok(Self(normalized))
    }

    /// Returns the normalized relative path string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for WorkspaceRelativePath {
    type Error = ToolError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<WorkspaceRelativePath> for String {
    fn from(value: WorkspaceRelativePath) -> Self {
        value.0
    }
}

impl fmt::Display for WorkspaceRelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Bounded file contents for `guest_fs_write`, accepting either UTF-8 text or raw byte arrays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GuestFileContents {
    /// UTF-8 text content.
    Text(String),
    /// Raw byte array content.
    Bytes(Vec<u8>),
}

impl GuestFileContents {
    /// Returns the payload as a byte slice.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Bytes(bytes) => bytes.as_slice(),
        }
    }

    /// Validates that the payload does not exceed [`MAX_FS_WRITE_BYTES`].
    pub fn validate(&self) -> Result<(), ToolError> {
        let len = self.as_bytes().len();
        if len > MAX_FS_WRITE_BYTES {
            return Err(ToolError::Validation {
                field: "contents".to_string(),
                reason: format!(
                    "file write size {len} bytes exceeds limit of {MAX_FS_WRITE_BYTES} bytes"
                ),
            });
        }
        Ok(())
    }
}

/// Validated HTTPS URL for policy-gated `guest_network_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ValidatedHttpsUrl(String);

impl ValidatedHttpsUrl {
    /// Parses and validates an HTTPS URL.
    pub fn new(raw: impl Into<String>) -> Result<Self, ToolError> {
        let raw = raw.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ToolError::Validation {
                field: "url".to_string(),
                reason: "url must not be empty".to_string(),
            });
        }
        if trimmed.len() > MAX_URL_LEN {
            return Err(ToolError::Validation {
                field: "url".to_string(),
                reason: format!(
                    "url length {} exceeds limit of {MAX_URL_LEN} bytes",
                    trimmed.len()
                ),
            });
        }
        if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(ToolError::Validation {
                field: "url".to_string(),
                reason: "url must not contain whitespace or control characters".to_string(),
            });
        }
        let Some(rest) = trimmed.strip_prefix("https://") else {
            return Err(ToolError::Validation {
                field: "url".to_string(),
                reason: "url must use the https:// scheme".to_string(),
            });
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if host.is_empty() || host.contains('@') {
            return Err(ToolError::Validation {
                field: "url".to_string(),
                reason: "url must specify a valid host without embedded credentials".to_string(),
            });
        }
        Ok(Self(trimmed.to_string()))
    }

    /// Returns the validated URL string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ValidatedHttpsUrl {
    type Error = ToolError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ValidatedHttpsUrl> for String {
    fn from(value: ValidatedHttpsUrl) -> Self {
        value.0
    }
}

impl fmt::Display for ValidatedHttpsUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Mouse button for GUI click actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    /// Primary left mouse button.
    Left,
    /// Secondary right mouse button.
    Right,
    /// Middle mouse button.
    Middle,
}

/// Typed GUI input actions dispatched to the guest display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum GuiAction {
    /// Moves the pointer to `(x, y)` in guest display coordinates.
    Move {
        /// Horizontal pixel coordinate.
        x: i32,
        /// Vertical pixel coordinate.
        y: i32,
    },
    /// Clicks `button` at `(x, y)` in guest display coordinates.
    Click {
        /// Mouse button to press.
        button: MouseButton,
        /// Horizontal pixel coordinate.
        x: i32,
        /// Vertical pixel coordinate.
        y: i32,
    },
    /// Double-clicks `button` at `(x, y)` in guest display coordinates.
    DoubleClick {
        /// Mouse button to press.
        button: MouseButton,
        /// Horizontal pixel coordinate.
        x: i32,
        /// Vertical pixel coordinate.
        y: i32,
    },
    /// Click-drags `button` from `(from_x, from_y)` to `(to_x, to_y)`.
    Drag {
        /// Mouse button to hold.
        button: MouseButton,
        /// Start horizontal coordinate.
        from_x: i32,
        /// Start vertical coordinate.
        from_y: i32,
        /// End horizontal coordinate.
        to_x: i32,
        /// End vertical coordinate.
        to_y: i32,
    },
    /// Types bounded UTF-8 text into the focused guest window.
    TypeText {
        /// Text to type.
        text: BoundedString<MAX_GUI_TEXT_LEN>,
    },
    /// Presses a single named key (e.g. `"Return"`, `"Tab"`).
    KeyPress {
        /// Key identifier.
        key: BoundedString<MAX_GUI_KEY_LEN>,
    },
    /// Presses an explicit shortcut sequence (e.g. `["ctrl", "l"]`).
    Hotkey {
        /// Key tokens in chord order (`1..=4` keys).
        keys: Vec<BoundedString<MAX_GUI_KEY_LEN>>,
    },
    /// Scrolls by `(dx, dy)` ticks.
    Scroll {
        /// Horizontal scroll delta.
        dx: i32,
        /// Vertical scroll delta.
        dy: i32,
    },
}

fn validate_coord_pair(x: i32, y: i32, max_x: i32, max_y: i32) -> Result<(), ToolError> {
    if !(0..=max_x).contains(&x) || !(0..=max_y).contains(&y) {
        return Err(ToolError::Validation {
            field: "coordinates".to_string(),
            reason: format!("coordinates ({x}, {y}) must be within 0..={max_x} x 0..={max_y}"),
        });
    }
    Ok(())
}

impl GuiAction {
    /// Validates coordinate bounds and non-empty text/key constraints.
    pub fn validate(&self) -> Result<(), ToolError> {
        self.validate_within_display(MAX_GUI_COORD, MAX_GUI_COORD)
    }

    /// Validates coordinates against concrete guest display bounds (`width x height`).
    pub fn validate_within_display(&self, width: i32, height: i32) -> Result<(), ToolError> {
        let max_x = width.saturating_sub(1).max(0);
        let max_y = height.saturating_sub(1).max(0);
        match self {
            Self::Move { x, y } | Self::Click { x, y, .. } | Self::DoubleClick { x, y, .. } => {
                validate_coord_pair(*x, *y, max_x, max_y)?
            }
            Self::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
                ..
            } => {
                validate_coord_pair(*from_x, *from_y, max_x, max_y)?;
                validate_coord_pair(*to_x, *to_y, max_x, max_y)?;
            }
            Self::TypeText { text } => {
                if text.as_str().is_empty() {
                    return Err(ToolError::Validation {
                        field: "text".to_string(),
                        reason: "type_text text must not be empty".to_string(),
                    });
                }
            }
            Self::KeyPress { key } => {
                let trimmed = key.as_str().trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
                    return Err(ToolError::Validation {
                        field: "key".to_string(),
                        reason: "key_press key must be a non-empty single key token".to_string(),
                    });
                }
            }
            Self::Hotkey { keys } => {
                if keys.is_empty() || keys.len() > 4 {
                    return Err(ToolError::Validation {
                        field: "keys".to_string(),
                        reason: "hotkey sequence must contain 1..=4 keys".to_string(),
                    });
                }
                for key in keys {
                    let trimmed = key.as_str().trim();
                    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
                        return Err(ToolError::Validation {
                            field: "keys".to_string(),
                            reason: "each hotkey token must be non-empty without whitespace"
                                .to_string(),
                        });
                    }
                }
            }
            Self::Scroll { dx, dy } => {
                if dx.abs() > MAX_GUI_COORD || dy.abs() > MAX_GUI_COORD {
                    return Err(ToolError::Validation {
                        field: "scroll".to_string(),
                        reason: format!("scroll delta ({dx}, {dy}) exceeds +/-{MAX_GUI_COORD}"),
                    });
                }
                if *dx == 0 && *dy == 0 {
                    return Err(ToolError::Validation {
                        field: "scroll".to_string(),
                        reason: "scroll delta (0, 0) has no effect".to_string(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Allowed HTTP methods for `guest_network_request`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    /// HTTP GET.
    #[default]
    Get,
    /// HTTP HEAD.
    Head,
    /// HTTP POST.
    Post,
    /// HTTP PUT.
    Put,
    /// HTTP DELETE.
    Delete,
}

/// Accept only a single bare identifier under the guest system application directory.
#[must_use]
pub fn valid_desktop_id(id: &str) -> bool {
    id.len() <= 80
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && !id.contains("..")
        && !id.ends_with(".desktop")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Resolve a qualified launcher ID only within the two system-owned XDG roots.
/// Personal desktop entries and arbitrary command lines are never accepted.
pub const DESKTOP_ROOTS: [(&str, &str); 2] = [
    ("system", "/usr/share/applications"),
    ("snap", "/var/lib/snapd/desktop/applications"),
];

/// The launcher is passed as one argument to GIO, never to a shell.
pub fn launcher_path(id: &str) -> Option<String> {
    let (scope, name) = id.split_once(':')?;
    let (_, root) = DESKTOP_ROOTS.iter().find(|(key, _)| *key == scope)?;
    valid_desktop_id(name).then(|| format!("{root}/{name}.desktop"))
}

fn checked_launcher(id: &str) -> Result<String, ToolError> {
    launcher_path(id).ok_or_else(|| ToolError::Validation {
        field: "desktop_id".into(),
        reason: "expected a qualified system application ID".into(),
    })
}

/// Validates that a `guest_shell` command is a bounded, bare executable name without shell syntax.
pub fn validate_shell_executable(command: &str) -> Result<(), ToolError> {
    if command.trim().is_empty() {
        return Err(ToolError::Validation {
            field: "command".to_string(),
            reason: "command must not be empty".to_string(),
        });
    }
    if command.chars().any(char::is_whitespace) {
        return Err(ToolError::Validation {
            field: "command".to_string(),
            reason: "command must be a single executable name without whitespace; pass arguments via 'args'".to_string(),
        });
    }
    if command.contains('/') || command.contains('\\') || command.contains("..") {
        return Err(ToolError::Validation {
            field: "command".to_string(),
            reason: "command must be a bare executable name without path separators or '..'"
                .to_string(),
        });
    }
    if command
        .chars()
        .any(|ch| ch.is_control() || SHELL_META_CHARS.contains(&ch))
    {
        return Err(ToolError::Validation {
            field: "command".to_string(),
            reason: "command contains forbidden control or shell metacharacters".to_string(),
        });
    }
    let lower = command.to_ascii_lowercase();
    if DISALLOWED_SHELL_BINARIES.contains(&lower.as_str()) {
        return Err(ToolError::Validation {
            field: "command".to_string(),
            reason: format!(
                "shell interpreter or privilege-escalation binary '{command}' is forbidden"
            ),
        });
    }
    Ok(())
}

/// Supported image-search providers for `guest_browser_search_images`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageSearchProvider {
    /// DuckDuckGo Images (`https://duckduckgo.com/?q=...&iax=images&ia=images`).
    #[default]
    #[serde(alias = "duckduckgo")]
    DuckDuckGo,
    /// Google Images (`https://www.google.com/search?tbm=isch&q=...`).
    Google,
}

impl ImageSearchProvider {
    /// Stable provider identifier string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duck_duck_go",
            Self::Google => "google",
        }
    }
}

/// Percent-encodes a search query per RFC 3986 unreserved characters.
fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            other => {
                use std::fmt::Write;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

/// Validates a search query and constructs a safe HTTPS image-search URL.
pub fn build_image_search_url(
    provider: ImageSearchProvider,
    query: &str,
) -> Result<ValidatedHttpsUrl, ToolError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(ToolError::Validation {
            field: "query".to_string(),
            reason: "search query must not be empty".to_string(),
        });
    }
    if trimmed.len() > MAX_SEARCH_QUERY_LEN {
        return Err(ToolError::Validation {
            field: "query".to_string(),
            reason: format!(
                "search query length {} exceeds maximum of {MAX_SEARCH_QUERY_LEN} bytes",
                trimmed.len()
            ),
        });
    }
    if trimmed.chars().any(|c| c.is_control() || c == '\0') {
        return Err(ToolError::Validation {
            field: "query".to_string(),
            reason: "search query must not contain control or NUL characters".to_string(),
        });
    }
    let encoded = percent_encode_query(trimmed);
    let raw_url = match provider {
        ImageSearchProvider::DuckDuckGo => {
            format!("https://duckduckgo.com/?q={encoded}&iax=images&ia=images")
        }
        ImageSearchProvider::Google => {
            format!("https://www.google.com/search?tbm=isch&q={encoded}")
        }
    };
    ValidatedHttpsUrl::new(raw_url)
}

/// Typed, policy-validated guest tool request parsed from [`AuthorizedToolCall`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestToolRequest {
    /// A visible, uniquely identified single-action accessibility control.
    GuestControlActivate {
        /// Hash of the verified foreground application, object and action label.
        handle: String,
    },
    /// A single observed desktop interaction, never a document writer.
    GuestSheetInput {
        /// Guest window ID at approval time.
        window: String,
        /// New filename in the confined workspace.
        path: GuestRelativePath,
        /// Bounded input selected by the model.
        input: crate::workbook::Input,
    },
    /// Launch a blank graphical handler or independently verify a saved chart.
    GuestSheet {
        /// Non-option workbook filename in the confined workspace.
        path: GuestRelativePath,
        /// Approved evidence and its provenance.
        series: Box<crate::workbook::Series>,
        /// Present only for a blank application launch.
        launcher: Option<String>,
    },
    /// Capture a guest display screenshot.
    GuestScreenshot {
        /// Maximum permitted screenshot size in bytes.
        max_bytes: usize,
    },
    /// Read a bounded file from the guest task workspace.
    GuestFsRead {
        /// Guest-relative file path.
        path: GuestRelativePath,
        /// Maximum permitted bytes to read.
        max_bytes: usize,
    },
    /// Write bounded contents to a file in the guest task workspace.
    GuestFsWrite {
        /// Guest-relative file path.
        path: GuestRelativePath,
        /// Bounded file contents.
        contents: GuestFileContents,
        /// Whether missing parent directories may be created inside the guest workspace.
        create_parents: bool,
    },
    /// Execute a discrete executable with bounded arguments in the unprivileged guest.
    GuestShell {
        /// Bare executable name (no shell interpolation).
        command: BoundedString<MAX_SHELL_COMMAND_LEN>,
        /// Discrete argument list.
        args: Vec<BoundedString<MAX_SHELL_ARG_LEN>>,
        /// Optional guest-relative working directory.
        working_dir: Option<GuestRelativePath>,
        /// Execution deadline in seconds.
        timeout_secs: u64,
    },
    /// Perform a typed GUI input action on the guest display.
    GuestGuiAct {
        /// Typed GUI action payload.
        action: GuiAction,
    },
    /// Visually grounded mouse click / double-click / move / scroll / type / key / hotkey / drag.
    GuestGuiClick {
        /// Underlying typed GUI action.
        action: GuiAction,
        /// Canonical tool name (`guest_gui_click`, `guest_gui_double_click`, etc.).
        tool_name: String,
        /// Visual screenshot ID basis observed before proposing the action.
        basis_screenshot_id: Option<String>,
        /// Short operator-readable purpose.
        purpose: Option<String>,
        /// Expected visible screen transition.
        expected_result: Option<String>,
    },
    /// Bounded wait followed by immediate post-wait screenshot observation.
    GuestGuiWait {
        /// Wait duration in milliseconds (`100..=10_000`).
        wait_ms: u64,
        /// Visual screenshot ID basis.
        basis_screenshot_id: Option<String>,
        /// Why waiting is necessary.
        purpose: Option<String>,
        /// Expected visual state after waiting.
        expected_result: Option<String>,
    },
    /// Read UTF-8 text from the guest X11 clipboard (`DISPLAY=:0`).
    GuestClipboardRead {
        /// Maximum clipboard bytes to return.
        max_bytes: usize,
        /// Optional basis screenshot ID.
        basis_screenshot_id: Option<String>,
        /// Why reading the clipboard.
        purpose: Option<String>,
    },
    /// Write UTF-8 text into the guest X11 clipboard (`DISPLAY=:0`).
    GuestClipboardWrite {
        /// Text payload to write.
        text: BoundedString<MAX_GUI_TEXT_LEN>,
        /// Optional basis screenshot ID.
        basis_screenshot_id: Option<String>,
        /// Why writing to the clipboard.
        purpose: Option<String>,
    },
    /// Launch a system desktop entry in the guest, without file or URL arguments.
    GuestAppOpen {
        /// Bare, validated system desktop ID.
        desktop_id: String,
    },
    /// Open a new guest workspace document in an isolated graphical terminal.
    GuestEditorOpen {
        /// A single bare, non-option .txt filename.
        path: String,
    },
    /// Open Xedit on one new, plain workspace document.
    GuestXeditOpen {
        /// Validated bare filename.
        path: String,
    },
    /// Open an unused workspace document with a selected system launcher.
    GuestDocumentOpen {
        /// Resolved system desktop entry.
        launcher: String,
        /// Validated bare filename.
        path: String,
    },
    /// Approved HTTPS navigation in a discovered browser.
    GuestBrowserIn {
        /// Resolved system desktop entry.
        launcher: String,
        /// Search results or one observed article.
        url: ValidatedHttpsUrl,
        /// Distinguishes a search from an article visit in audit evidence.
        search: bool,
    },
    /// A public web search rendered in guest Brave.
    GuestBrowserSearchWeb {
        /// Generated by the typed adapter, never an arbitrary search endpoint.
        url: ValidatedHttpsUrl,
    },
    /// Launch Brave Browser inside the isolated guest display (never Firefox).
    GuestBrowserOpen {
        /// Optional validated initial HTTPS URL.
        url: Option<ValidatedHttpsUrl>,
        /// Optional basis screenshot ID.
        basis_screenshot_id: Option<String>,
        /// Why opening Brave.
        purpose: Option<String>,
    },
    /// Perform a policy-gated outbound HTTPS request from inside the guest.
    GuestNetworkRequest {
        /// HTTP method.
        method: HttpMethod,
        /// Validated HTTPS URL.
        url: ValidatedHttpsUrl,
        /// Maximum permitted response size in bytes.
        max_response_bytes: usize,
        /// Request deadline in seconds.
        timeout_secs: u64,
    },
    /// Launch/navigate the guest browser to an image-search page (policy-gated egress).
    GuestBrowserSearchImages {
        /// Validated search query.
        query: BoundedString<MAX_SEARCH_QUERY_LEN>,
        /// Selected image-search provider.
        provider: ImageSearchProvider,
        /// Validated HTTPS search URL constructed deterministically by Rust.
        url: ValidatedHttpsUrl,
    },
    /// Stage a granted host workspace relative path into the guest workspace.
    WorkspaceStage {
        /// Workspace-relative path to stage.
        path: WorkspaceRelativePath,
    },
    /// Copy back an approved guest-modified path via the workspace broker.
    WorkspaceCopyBack {
        /// Workspace-relative path to copy back.
        path: WorkspaceRelativePath,
    },
}

const fn default_max_screenshot_bytes() -> usize {
    DEFAULT_MAX_SCREENSHOT_BYTES
}

const fn default_max_fs_read_bytes() -> usize {
    DEFAULT_MAX_FS_READ_BYTES
}

const fn default_max_network_response_bytes() -> usize {
    DEFAULT_MAX_NETWORK_RESPONSE_BYTES
}

const fn default_tool_timeout_secs() -> u64 {
    DEFAULT_TOOL_TIMEOUT_SECS
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuestScreenshot {
    #[serde(default = "default_max_screenshot_bytes")]
    max_bytes: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuestBrowserSearchImages {
    query: BoundedString<MAX_SEARCH_QUERY_LEN>,
    #[serde(default)]
    provider: ImageSearchProvider,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuestFsRead {
    path: GuestRelativePath,
    #[serde(default = "default_max_fs_read_bytes")]
    max_bytes: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuestFsWrite {
    path: GuestRelativePath,
    contents: GuestFileContents,
    #[serde(default)]
    create_parents: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuestShell {
    command: BoundedString<MAX_SHELL_COMMAND_LEN>,
    #[serde(default)]
    args: Vec<BoundedString<MAX_SHELL_ARG_LEN>>,
    #[serde(default)]
    working_dir: Option<GuestRelativePath>,
    #[serde(default = "default_tool_timeout_secs")]
    timeout_secs: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuestNetworkRequest {
    #[serde(default)]
    method: HttpMethod,
    url: ValidatedHttpsUrl,
    #[serde(default = "default_max_network_response_bytes")]
    max_response_bytes: usize,
    #[serde(default = "default_tool_timeout_secs")]
    timeout_secs: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkspacePath {
    path: WorkspaceRelativePath,
}

const fn default_mouse_button_left() -> MouseButton {
    MouseButton::Left
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuiCoordAction {
    x: i32,
    y: i32,
    #[serde(default = "default_mouse_button_left")]
    button: MouseButton,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    expected_result: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuiScroll {
    #[serde(default)]
    dx: i32,
    dy: i32,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    expected_result: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuiType {
    text: BoundedString<MAX_GUI_TEXT_LEN>,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    expected_result: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuiPressKey {
    key: BoundedString<MAX_GUI_KEY_LEN>,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    expected_result: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuiHotkey {
    keys: Vec<BoundedString<MAX_GUI_KEY_LEN>>,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    expected_result: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuiDrag {
    from_x: i32,
    from_y: i32,
    to_x: i32,
    to_y: i32,
    #[serde(default = "default_mouse_button_left")]
    button: MouseButton,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    expected_result: Option<String>,
}

const fn default_wait_ms() -> u64 {
    1_500
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuiWait {
    #[serde(default = "default_wait_ms")]
    wait_ms: u64,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    expected_result: Option<String>,
}

const fn default_clipboard_max_bytes() -> usize {
    16 * 1024
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClipboardRead {
    #[serde(default = "default_clipboard_max_bytes")]
    max_bytes: usize,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClipboardWrite {
    text: BoundedString<MAX_GUI_TEXT_LEN>,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBrowserOpen {
    #[serde(default)]
    url: Option<ValidatedHttpsUrl>,
    #[serde(default)]
    basis_screenshot_id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
}

fn parse_args<T: for<'de> Deserialize<'de>>(
    tool_name: &str,
    call: &AuthorizedToolCall,
) -> Result<T, ToolError> {
    let map: serde_json::Map<String, serde_json::Value> = call
        .proposal()
        .arguments
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    serde_json::from_value(serde_json::Value::Object(map)).map_err(|err| ToolError::InvalidSchema {
        tool_name: tool_name.to_string(),
        reason: err.to_string(),
    })
}

fn validate_bound(field: &str, value: usize, min: usize, max: usize) -> Result<(), ToolError> {
    if value < min || value > max {
        return Err(ToolError::Validation {
            field: field.to_string(),
            reason: format!("{field} value {value} must be within {min}..={max}"),
        });
    }
    Ok(())
}

fn validate_timeout(timeout_secs: u64) -> Result<(), ToolError> {
    if timeout_secs == 0 || timeout_secs > MAX_TOOL_TIMEOUT_SECS {
        return Err(ToolError::Validation {
            field: "timeout_secs".to_string(),
            reason: format!(
                "timeout_secs {timeout_secs} must be within 1..={MAX_TOOL_TIMEOUT_SECS}"
            ),
        });
    }
    Ok(())
}

impl GuestToolRequest {
    /// Parses and validates a [`GuestToolRequest`] exclusively from a policy-minted [`AuthorizedToolCall`].
    pub fn from_authorized_call(call: &AuthorizedToolCall) -> Result<Self, ToolError> {
        let proposal_name = call.proposal().tool_name.as_str();
        let classified_name = call.classification().tool_name.as_str();
        if proposal_name != classified_name {
            return Err(ToolError::PolicyMismatch {
                expected: classified_name.to_string(),
                actual: proposal_name.to_string(),
            });
        }

        let request = match proposal_name {
            "guest_control_activate" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Control {
                    label: String,
                    handle: String,
                }
                let Control { label, handle } = parse_args(proposal_name, call)?;
                if label.is_empty()
                    || label.len() > 80
                    || label.chars().any(char::is_control)
                    || handle.len() != 64
                    || !handle.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(ToolError::Validation {
                        field: "control".into(),
                        reason: "expected an observed control and handle".into(),
                    });
                }
                Self::GuestControlActivate { handle }
            }
            "guest_sheet_input" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Input {
                    path: String,
                    desktop_id: String,
                    window: String,
                    pid: u32,
                    input: crate::workbook::Input,
                }
                let Input {
                    path,
                    desktop_id,
                    window,
                    pid,
                    input,
                } = parse_args(proposal_name, call)?;
                checked_launcher(&desktop_id)?;
                if !crate::workbook::valid_path(&path)
                    || !input.valid()
                    || pid == 0
                    || !window.strip_prefix("0x").is_some_and(|w| {
                        w.len() <= 8 && u32::from_str_radix(w, 16).is_ok_and(|n| n > 0)
                    })
                {
                    return Err(ToolError::Validation {
                        field: "input".into(),
                        reason: "expected a bound GUI action".into(),
                    });
                }
                Self::GuestSheetInput {
                    path: GuestRelativePath::new(path)?,
                    window,
                    input,
                }
            }
            "guest_sheet_open" | "guest_sheet_verify" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Book {
                    path: String,
                    series: Box<crate::workbook::Series>,
                    desktop_id: Option<String>,
                }
                let Book {
                    path,
                    series,
                    desktop_id,
                } = parse_args(proposal_name, call)?;
                if !crate::workbook::valid_path(&path)
                    || !series.valid()
                    || (proposal_name == "guest_sheet_open") != desktop_id.is_some()
                {
                    return Err(ToolError::Validation {
                        field: "workbook".into(),
                        reason: "expected a supported workbook filename and bounded literal series"
                            .into(),
                    });
                }
                Self::GuestSheet {
                    path: GuestRelativePath::new(path)?,
                    series,
                    launcher: desktop_id.as_deref().map(checked_launcher).transpose()?,
                }
            }
            "guest_screenshot" => {
                let raw: RawGuestScreenshot = parse_args(proposal_name, call)?;
                validate_bound("max_bytes", raw.max_bytes, 1, MAX_SCREENSHOT_BYTES)?;
                Self::GuestScreenshot {
                    max_bytes: raw.max_bytes,
                }
            }
            "guest_fs_read" => {
                let raw: RawGuestFsRead = parse_args(proposal_name, call)?;
                validate_bound("max_bytes", raw.max_bytes, 1, MAX_FS_READ_BYTES)?;
                Self::GuestFsRead {
                    path: raw.path,
                    max_bytes: raw.max_bytes,
                }
            }
            "guest_fs_write" => {
                let raw: RawGuestFsWrite = parse_args(proposal_name, call)?;
                raw.contents.validate()?;
                Self::GuestFsWrite {
                    path: raw.path,
                    contents: raw.contents,
                    create_parents: raw.create_parents,
                }
            }
            "guest_shell" => {
                let raw: RawGuestShell = parse_args(proposal_name, call)?;
                validate_shell_executable(raw.command.as_str())?;
                if raw.args.len() > MAX_SHELL_ARGS {
                    return Err(ToolError::Validation {
                        field: "args".to_string(),
                        reason: format!(
                            "args count {} exceeds limit of {MAX_SHELL_ARGS}",
                            raw.args.len()
                        ),
                    });
                }
                validate_timeout(raw.timeout_secs)?;
                Self::GuestShell {
                    command: raw.command,
                    args: raw.args,
                    working_dir: raw.working_dir,
                    timeout_secs: raw.timeout_secs,
                }
            }
            "guest_gui_act" => {
                let action: GuiAction = parse_args(proposal_name, call)?;
                action.validate()?;
                Self::GuestGuiAct { action }
            }
            "guest_gui_click" => {
                let raw: RawGuiCoordAction = parse_args(proposal_name, call)?;
                let action = GuiAction::Click {
                    button: raw.button,
                    x: raw.x,
                    y: raw.y,
                };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_double_click" => {
                let raw: RawGuiCoordAction = parse_args(proposal_name, call)?;
                let action = GuiAction::DoubleClick {
                    button: raw.button,
                    x: raw.x,
                    y: raw.y,
                };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_move" => {
                let raw: RawGuiCoordAction = parse_args(proposal_name, call)?;
                let action = GuiAction::Move { x: raw.x, y: raw.y };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_scroll" => {
                let raw: RawGuiScroll = parse_args(proposal_name, call)?;
                let action = GuiAction::Scroll {
                    dx: raw.dx,
                    dy: raw.dy,
                };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_type" => {
                let raw: RawGuiType = parse_args(proposal_name, call)?;
                let action = GuiAction::TypeText { text: raw.text };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_press_key" => {
                let raw: RawGuiPressKey = parse_args(proposal_name, call)?;
                let action = GuiAction::KeyPress { key: raw.key };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_hotkey" => {
                let raw: RawGuiHotkey = parse_args(proposal_name, call)?;
                let action = GuiAction::Hotkey { keys: raw.keys };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_drag" => {
                let raw: RawGuiDrag = parse_args(proposal_name, call)?;
                let action = GuiAction::Drag {
                    button: raw.button,
                    from_x: raw.from_x,
                    from_y: raw.from_y,
                    to_x: raw.to_x,
                    to_y: raw.to_y,
                };
                action.validate()?;
                Self::GuestGuiClick {
                    action,
                    tool_name: proposal_name.to_string(),
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_gui_wait" => {
                let raw: RawGuiWait = parse_args(proposal_name, call)?;
                if !(100..=10_000).contains(&raw.wait_ms) {
                    return Err(ToolError::Validation {
                        field: "wait_ms".to_string(),
                        reason: "wait_ms must be between 100 and 10000 ms".to_string(),
                    });
                }
                Self::GuestGuiWait {
                    wait_ms: raw.wait_ms,
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                    expected_result: raw.expected_result,
                }
            }
            "guest_clipboard_read" => {
                let raw: RawClipboardRead = parse_args(proposal_name, call)?;
                validate_bound("max_bytes", raw.max_bytes, 1, 128 * 1024)?;
                Self::GuestClipboardRead {
                    max_bytes: raw.max_bytes,
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                }
            }
            "guest_clipboard_write" => {
                let raw: RawClipboardWrite = parse_args(proposal_name, call)?;
                Self::GuestClipboardWrite {
                    text: raw.text,
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                }
            }
            "guest_editor_open"
            | "guest_editor_type"
            | "guest_xedit_open"
            | "guest_xedit_type"
            | "guest_document_open"
            | "guest_document_type" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Document {
                    path: String,
                    desktop_id: Option<String>,
                    #[serde(default)]
                    text: Option<String>,
                }
                let Document {
                    path,
                    text,
                    desktop_id,
                } = parse_args(proposal_name, call)?;
                let launcher = if proposal_name.starts_with("guest_document_") {
                    Some(checked_launcher(desktop_id.as_deref().unwrap_or_default())?)
                } else if desktop_id.is_some() {
                    return Err(ToolError::Validation {
                        field: "desktop_id".into(),
                        reason: "unexpected launcher".into(),
                    });
                } else {
                    None
                };
                let valid = path.strip_suffix(".txt").is_some_and(|stem| {
                    stem.len() <= 60
                        && stem.starts_with(|c: char| c.is_ascii_alphanumeric())
                        && stem
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                });
                if !valid {
                    return Err(ToolError::Validation {
                        field: "path".into(),
                        reason: "expected a simple workspace text filename".into(),
                    });
                }
                match (proposal_name, text) {
                    ("guest_editor_open", None) => Self::GuestEditorOpen { path },
                    ("guest_xedit_open", None) => Self::GuestXeditOpen { path },
                    ("guest_document_open", None) => Self::GuestDocumentOpen {
                        launcher: launcher.ok_or_else(|| ToolError::Validation {
                            field: "desktop_id".into(),
                            reason: "missing launcher".into(),
                        })?,
                        path,
                    },
                    (
                        "guest_editor_type" | "guest_xedit_type" | "guest_document_type",
                        Some(text),
                    ) if text.len() <= 640
                        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
                        && text.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) =>
                    {
                        let action = GuiAction::TypeText {
                            text: BoundedString::new(text)?,
                        };
                        action.validate()?;
                        Self::GuestGuiClick {
                            action,
                            tool_name: proposal_name.into(),
                            basis_screenshot_id: None,
                            purpose: Some(format!("type into {path}")),
                            expected_result: None,
                        }
                    }
                    _ => {
                        return Err(ToolError::Validation {
                            field: "text".into(),
                            reason: "expected a single printable paragraph only for editor typing"
                                .into(),
                        });
                    }
                }
            }
            "guest_app_open" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Open {
                    desktop_id: String,
                }
                let Open { desktop_id } = parse_args(proposal_name, call)?;
                if !valid_desktop_id(&desktop_id) && launcher_path(&desktop_id).is_none() {
                    return Err(ToolError::Validation {
                        field: "desktop_id".into(),
                        reason: "expected a system or qualified registered desktop ID".into(),
                    });
                }
                Self::GuestAppOpen { desktop_id }
            }
            "guest_browser_open" => {
                let raw: RawBrowserOpen = parse_args(proposal_name, call)?;
                Self::GuestBrowserOpen {
                    url: raw.url,
                    basis_screenshot_id: raw.basis_screenshot_id,
                    purpose: raw.purpose,
                }
            }
            "guest_network_request" => {
                let raw: RawGuestNetworkRequest = parse_args(proposal_name, call)?;
                validate_bound(
                    "max_response_bytes",
                    raw.max_response_bytes,
                    1,
                    MAX_NETWORK_RESPONSE_BYTES,
                )?;
                validate_timeout(raw.timeout_secs)?;
                Self::GuestNetworkRequest {
                    method: raw.method,
                    url: raw.url,
                    max_response_bytes: raw.max_response_bytes,
                    timeout_secs: raw.timeout_secs,
                }
            }
            "guest_browser_open_in" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Navigation {
                    desktop_id: String,
                    url: ValidatedHttpsUrl,
                }
                let Navigation { desktop_id, url } = parse_args(proposal_name, call)?;
                Self::GuestBrowserIn {
                    launcher: checked_launcher(&desktop_id)?,
                    url,
                    search: false,
                }
            }
            "guest_browser_search_web" | "guest_browser_search_in" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Search {
                    query: BoundedString<128>,
                    desktop_id: Option<String>,
                }
                let Search { query, desktop_id } = parse_args(proposal_name, call)?;
                let q = query.as_str();
                if q.trim().is_empty() || q.chars().any(char::is_control) {
                    return Err(ToolError::Validation {
                        field: "query".into(),
                        reason: "expected a bounded web search phrase".into(),
                    });
                }
                let url = ValidatedHttpsUrl::new(format!(
                    "https://lite.duckduckgo.com/lite/?q={}",
                    percent_encode_query(q)
                ))?;
                if proposal_name == "guest_browser_search_in" {
                    Self::GuestBrowserIn {
                        launcher: checked_launcher(desktop_id.as_deref().unwrap_or_default())?,
                        url,
                        search: true,
                    }
                } else if desktop_id.is_none() {
                    Self::GuestBrowserSearchWeb { url }
                } else {
                    return Err(ToolError::Validation {
                        field: "desktop_id".into(),
                        reason: "unexpected launcher".into(),
                    });
                }
            }
            "guest_browser_search_images" => {
                let raw: RawGuestBrowserSearchImages = parse_args(proposal_name, call)?;
                let url = build_image_search_url(raw.provider, raw.query.as_str())?;
                Self::GuestBrowserSearchImages {
                    query: raw.query,
                    provider: raw.provider,
                    url,
                }
            }
            "workspace_stage" => {
                let raw: RawWorkspacePath = parse_args(proposal_name, call)?;
                Self::WorkspaceStage { path: raw.path }
            }
            "workspace_copy_back" => {
                let raw: RawWorkspacePath = parse_args(proposal_name, call)?;
                Self::WorkspaceCopyBack { path: raw.path }
            }
            other => {
                return Err(ToolError::InvalidSchema {
                    tool_name: other.to_string(),
                    reason: format!("unsupported tool '{other}'"),
                });
            }
        };

        Ok(request)
    }

    /// Returns the canonical tool name for this request.
    #[must_use]
    pub fn tool_name(&self) -> &str {
        match self {
            Self::GuestSheetInput { .. } => "guest_sheet_input",
            Self::GuestControlActivate { .. } => "guest_control_activate",
            Self::GuestSheet {
                launcher: Some(_), ..
            } => "guest_sheet_open",
            Self::GuestSheet { launcher: None, .. } => "guest_sheet_verify",
            Self::GuestScreenshot { .. } => "guest_screenshot",
            Self::GuestFsRead { .. } => "guest_fs_read",
            Self::GuestFsWrite { .. } => "guest_fs_write",
            Self::GuestShell { .. } => "guest_shell",
            Self::GuestGuiAct { .. } => "guest_gui_act",
            Self::GuestGuiClick { tool_name, .. } => tool_name.as_str(),
            Self::GuestGuiWait { .. } => "guest_gui_wait",
            Self::GuestClipboardRead { .. } => "guest_clipboard_read",
            Self::GuestClipboardWrite { .. } => "guest_clipboard_write",
            Self::GuestXeditOpen { .. } => "guest_xedit_open",
            Self::GuestDocumentOpen { .. } => "guest_document_open",
            Self::GuestBrowserIn { search: true, .. } => "guest_browser_search_in",
            Self::GuestBrowserIn { search: false, .. } => "guest_browser_open_in",
            Self::GuestBrowserSearchWeb { .. } => "guest_browser_search_web",
            Self::GuestEditorOpen { .. } => "guest_editor_open",
            Self::GuestAppOpen { .. } => "guest_app_open",
            Self::GuestBrowserOpen { .. } => "guest_browser_open",
            Self::GuestNetworkRequest { .. } => "guest_network_request",
            Self::GuestBrowserSearchImages { .. } => "guest_browser_search_images",
            Self::WorkspaceStage { .. } => "workspace_stage",
            Self::WorkspaceCopyBack { .. } => "workspace_copy_back",
        }
    }

    /// Returns `true` if this request performs a consequential side effect requiring post-action observation.
    #[must_use]
    pub const fn requires_post_action_observation(&self) -> bool {
        matches!(
            self,
            Self::GuestSheetInput { .. }
                | Self::GuestControlActivate { .. }
                | Self::GuestSheet {
                    launcher: Some(_),
                    ..
                }
                | Self::GuestGuiAct { .. }
                | Self::GuestGuiClick { .. }
                | Self::GuestGuiWait { .. }
                | Self::GuestXeditOpen { .. }
                | Self::GuestDocumentOpen { .. }
                | Self::GuestBrowserIn { .. }
                | Self::GuestBrowserSearchWeb { .. }
                | Self::GuestEditorOpen { .. }
                | Self::GuestAppOpen { .. }
                | Self::GuestBrowserOpen { .. }
                | Self::GuestShell { .. }
                | Self::GuestFsWrite { .. }
                | Self::GuestBrowserSearchImages { .. }
        )
    }

    /// Returns the effective execution deadline for this request.
    #[must_use]
    pub const fn deadline(&self) -> Duration {
        match self {
            Self::GuestShell { timeout_secs, .. }
            | Self::GuestNetworkRequest { timeout_secs, .. } => Duration::from_secs(*timeout_secs),
            Self::GuestSheetInput { .. }
            | Self::GuestControlActivate { .. }
            | Self::GuestSheet { .. }
            | Self::GuestScreenshot { .. }
            | Self::GuestFsRead { .. }
            | Self::GuestFsWrite { .. }
            | Self::GuestGuiAct { .. }
            | Self::GuestGuiClick { .. }
            | Self::GuestGuiWait { .. }
            | Self::GuestClipboardRead { .. }
            | Self::GuestClipboardWrite { .. }
            | Self::GuestXeditOpen { .. }
            | Self::GuestDocumentOpen { .. }
            | Self::GuestBrowserIn { .. }
            | Self::GuestBrowserSearchWeb { .. }
            | Self::GuestEditorOpen { .. }
            | Self::GuestAppOpen { .. }
            | Self::GuestBrowserOpen { .. }
            | Self::GuestBrowserSearchImages { .. }
            | Self::WorkspaceStage { .. }
            | Self::WorkspaceCopyBack { .. } => Duration::from_secs(DEFAULT_TOOL_TIMEOUT_SECS),
        }
    }
}
