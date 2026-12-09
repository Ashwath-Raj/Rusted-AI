//! Accessible, dense autonomous-operations console stylesheet for the Control Room.
//!
//! Dark mode is the default (`[data-theme="dark"]`); light mode is optional
//! (`[data-theme="light"]`). Includes visible focus indicators and responsive
//! collapsible sidebar rules targeting WCAG 2.2 AA contrast.

/// Embedded Control Room CSS served with the Leptos Control Room UI.
pub const CONTROL_ROOM_CSS: &str = r#"
:root, [data-theme="dark"] {
  --bg-canvas: #0d1117;
  --bg-surface: #161b22;
  --bg-elevated: #1f2630;
  --border-subtle: #30363d;
  --text-primary: #e6edf3;
  --text-secondary: #9da7b3;
  --accent-blue: #3b82f6;
  --accent-blue-hover: #2563eb;
  --focus-ring: #60a5fa;
  --status-ok: #22c55e;
  --status-warn: #f59e0b;
  --status-danger: #ef4444;
  --status-muted: #64748b;
}

[data-theme="light"] {
  --bg-canvas: #f8fafc;
  --bg-surface: #ffffff;
  --bg-elevated: #f1f5f9;
  --border-subtle: #cbd5e1;
  --text-primary: #0f172a;
  --text-secondary: #475569;
  --accent-blue: #2563eb;
  --accent-blue-hover: #1d4ed8;
  --focus-ring: #1d4ed8;
  --status-ok: #15803d;
  --status-warn: #b45309;
  --status-danger: #b91c1c;
  --status-muted: #475569;
}

* { box-sizing: border-box; }
body {
  margin: 0;
  background: var(--bg-canvas);
  color: var(--text-primary);
  font-family: ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  font-size: 14px;
  line-height: 1.45;
}

:focus-visible {
  outline: 2px solid var(--focus-ring);
  outline-offset: 2px;
}

.cr-shell {
  display: grid;
  grid-template-columns: 240px 1fr;
  min-height: 100vh;
}

.cr-sidebar {
  background: var(--bg-surface);
  border-right: 1px solid var(--border-subtle);
  padding: 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.cr-sidebar.collapsed {
  display: none;
}

.cr-nav-btn {
  display: flex;
  align-items: center;
  width: 100%;
  padding: 8px 10px;
  background: transparent;
  color: var(--text-primary);
  border: 1px solid transparent;
  border-radius: 6px;
  text-align: left;
  cursor: pointer;
  font-weight: 500;
}

.cr-nav-btn[aria-current="page"] {
  background: var(--bg-elevated);
  border-color: var(--accent-blue);
  color: var(--accent-blue);
}

.cr-main {
  padding: 16px;
  display: flex;
  flex-direction: column;
  gap: 14px;
  min-width: 0;
}

.cr-card {
  background: var(--bg-surface);
  border: 1px solid var(--border-subtle);
  border-radius: 8px;
  padding: 12px 14px;
}

.cr-badge {
  display: inline-block;
  padding: 2px 7px;
  border-radius: 4px;
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.03em;
  text-transform: uppercase;
  border: 1px solid var(--border-subtle);
}

.stage-proposed { color: var(--text-secondary); }
.stage-authorized { color: var(--accent-blue); border-color: var(--accent-blue); }
.stage-executed { color: var(--status-warn); border-color: var(--status-warn); }
.stage-observed { color: var(--focus-ring); border-color: var(--focus-ring); }
.stage-verified { color: var(--status-ok); border-color: var(--status-ok); }

.risk-critical, .risk-high { color: var(--status-danger); border-color: var(--status-danger); }
.risk-medium { color: var(--status-warn); border-color: var(--status-warn); }
.risk-low { color: var(--status-ok); border-color: var(--status-ok); }

.cr-btn-primary {
  background: var(--accent-blue);
  color: #ffffff;
  border: none;
  border-radius: 6px;
  padding: 7px 12px;
  font-weight: 600;
  cursor: pointer;
}
.cr-btn-primary:hover:not(:disabled) { background: var(--accent-blue-hover); }
.cr-btn-primary:disabled { opacity: 0.5; cursor: not-allowed; }

.cr-screenshot {
  max-width: 100%;
  height: auto;
  object-fit: contain;
  border: 1px solid var(--border-subtle);
  border-radius: 6px;
}

@media (max-width: 900px) {
  .cr-shell { grid-template-columns: 1fr; }
  .cr-sidebar { border-right: none; border-bottom: 1px solid var(--border-subtle); }
}
"#;
