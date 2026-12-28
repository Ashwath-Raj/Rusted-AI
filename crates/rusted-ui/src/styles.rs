//! Control Room CSS stylesheet matching the approved RUSTED AI design tokens and layout spec.

/// Stylesheet served at `/assets/control_room.css` and embedded by Leptos components.
pub const CONTROL_ROOM_CSS: &str = concat!(
    r#"
:root, [data-theme="dark"] {
  color-scheme: dark;
  --app-bg: #0B1118;
  --panel: #121C27;
  --panel-raised: #182532;
  --panel-inset: #0D1721;
  --panel-hover: #1D3041;
  --border: #33485B;
  --border-strong: #50677A;
  --text-primary: #E8F0F7;
  --text-secondary: #A9BAC9;
  --text-muted: #73889B;
  --accent: #149DF0;
  --accent-bright: #26B8FF;
  --accent-muted: #164B73;
  --success: #35D47A;
  --warning: #E6B451;
  --danger: #F0646B;
  --info: #63BDF5;
  --font-sans: "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  --font-mono: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
}

* { box-sizing: border-box; }
html, body { height: 100%; margin: 0; padding: 0; background: var(--app-bg); color: var(--text-primary); font-family: var(--font-sans); font-size: 13px; line-height: 1.4; }
[hidden] { display: none !important; }
.cr-main { max-width: 980px; margin: auto; padding: clamp(14px, 3vw, 32px); overflow-wrap: anywhere; }
.cr-main a:not(.cr-btn) { color: var(--accent-bright); }
.cr-main .cr-card { margin: 16px 0; padding: 18px; border: 1px solid var(--border); border-radius: 10px; background: var(--panel); }
.cr-main h1, .cr-main h2 { margin: 0 0 12px; }
.cr-main .cr-eyebrow, .cr-main .cr-muted { color: var(--text-secondary); }
.cr-main ol { list-style: none; padding: 0; }
.cr-main li { border-top: 1px solid var(--border); padding: 10px 0; }
.cr-main pre { white-space: pre-wrap; }
.cr-main summary { cursor: pointer; color: var(--accent-bright); }
.cr-main form { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; margin-top: 12px; }
.cr-main button, .cr-main input:not([type=checkbox]) { padding: 8px; border: 1px solid var(--border); border-radius: 6px; }

:focus-visible {
  outline: 2px solid var(--accent-bright);
  outline-offset: 2px;
}

.cr-mono { font-family: var(--font-mono); font-variant-numeric: tabular-nums; }
.cr-muted-val { color: var(--text-muted); font-size: 11px; }
.cr-empty { color: var(--text-muted); padding: 12px; text-align: center; font-size: 12px; }
.cr-error { color: var(--danger); font-size: 12px; }
.cr-unavailable { color: var(--text-muted); font-size: 12px; margin: 4px 0 8px; }

.cr-app {
  display: grid;
  grid-template-rows: 52px minmax(0, 1fr) auto;
  height: 100vh;
  width: 100%;
  overflow: hidden;
  background: var(--app-bg);
}
.cr-app-vm-only { grid-template-rows: 52px minmax(0, 1fr); }
.cr-vm-detached-main { margin: 10px; }
.cr-panel-head-inline { border: none; padding: 0; }
.cr-logs-scroll { max-height: none; }
.cr-modal-sm { width: min(420px, 92vw); }
.cr-btn-row-end { justify-content: flex-end; }

/* Header */
.cr-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 0 14px;
  background: var(--panel);
  border-bottom: 1px solid var(--border);
  min-width: 0;
  position: relative;
  z-index: 20;
}

.cr-brand {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.cr-brand-mark { width: 26px; height: 26px; flex: 0 0 auto; }
.cr-brand-title { display: flex; flex-direction: column; min-width: 0; }
.cr-brand-title strong { font-size: 13px; letter-spacing: 0.08em; font-weight: 700; color: var(--text-primary); }
.cr-brand-title span { font-size: 11px; color: var(--text-muted); }

.cr-header-chips {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: nowrap;
  overflow-x: auto;
  min-width: 0;
}

.cr-header-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: 0 0 auto;
  position: relative;
}

.cr-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 4px 9px;
  border-radius: 999px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  color: var(--text-secondary);
  font-size: 11px;
  font-weight: 600;
  white-space: nowrap;
}
.cr-pill-ok { border-color: rgba(53, 212, 122, 0.4); color: var(--success); }
.cr-pill-warn { border-color: rgba(230, 180, 81, 0.45); color: var(--warning); }
.cr-pill-danger { border-color: rgba(240, 100, 107, 0.45); color: var(--danger); }
.cr-pill-accent { border-color: rgba(20, 157, 240, 0.45); color: var(--info); }
.cr-pill-muted { color: var(--text-muted); }

/* Buttons & Inputs */
.cr-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  min-height: 30px;
  padding: 4px 10px;
  border-radius: 7px;
  border: 1px solid var(--border);
  background: var(--panel-raised);
  color: var(--text-primary);
  font-family: inherit;
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  text-decoration: none;
  white-space: nowrap;
  transition: background-color 120ms ease, border-color 120ms ease;
}
.cr-btn:hover:not(:disabled) { background: var(--panel-hover); border-color: var(--border-strong); }
.cr-btn:active:not(:disabled) { background: var(--panel-inset); }
.cr-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.cr-btn-primary { background: var(--accent); border-color: var(--accent); color: #ffffff; }
.cr-btn-primary:hover:not(:disabled) { background: var(--accent-bright); border-color: var(--accent-bright); }
.cr-btn-danger { background: rgba(240, 100, 107, 0.14); border-color: rgba(240, 100, 107, 0.5); color: var(--danger); }
.cr-btn-danger:hover:not(:disabled) { background: rgba(240, 100, 107, 0.24); }
.cr-btn-row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }

.cr-input, .cr-select {
  min-height: 30px;
  padding: 4px 9px;
  border-radius: 7px;
  border: 1px solid var(--border);
  background-color: var(--panel-inset);
  color: var(--text-primary);
  font-family: inherit;
  font-size: 12px;
}
.cr-select {
  -webkit-appearance: none;
  appearance: none;
  padding-right: 22px;
  background-image: linear-gradient(45deg, transparent 50%, var(--text-secondary) 50%), linear-gradient(135deg, var(--text-secondary) 50%, transparent 50%);
  background-position: calc(100% - 12px) 50%, calc(100% - 7px) 50%;
  background-size: 5px 5px, 5px 5px;
  background-repeat: no-repeat;
}

/* Badges */
.cr-badge {
  display: inline-flex;
  align-items: center;
  padding: 2px 6px;
  border-radius: 5px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  color: var(--text-secondary);
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.04em;
  text-transform: uppercase;
}
.cr-badge-ok { color: var(--success); border-color: rgba(53, 212, 122, 0.4); }
.cr-badge-warn { color: var(--warning); border-color: rgba(230, 180, 81, 0.45); }
.cr-badge-danger { color: var(--danger); border-color: rgba(240, 100, 107, 0.45); }
.cr-badge-muted { color: var(--text-muted); }

/* Main grid: Telemetry collapsed by default so VM + Agent Chat breathe cleanly */
.cr-grid {
  display: grid;
  grid-template-columns: minmax(235px, 19fr) minmax(420px, 43fr) minmax(340px, 38fr);
  gap: 10px;
  padding: 10px;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}
@media (min-width: 1280px) {
  .cr-grid[data-telemetry="closed"] .cr-telemetry-col { display: none; }
  .cr-grid[data-telemetry="open"] {
    grid-template-columns: minmax(230px, 18fr) minmax(390px, 40fr) minmax(290px, 25fr) minmax(215px, 17fr);
  }
}

.cr-col {
  display: flex;
  flex-direction: column;
  gap: 10px;
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 10px;
}

.cr-panel-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-bottom: 6px;
  border-bottom: 1px solid var(--border);
  font-size: 11px;
  font-weight: 700;
  text-transform: uppercase;
  letter-spacing: 0.07em;
  color: var(--text-secondary);
}

.cr-section { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.cr-scroll-list { display: flex; flex-direction: column; gap: 6px; max-height: 220px; overflow-y: auto; min-width: 0; }

/* Left Column: Tasks, Files, Quick Actions, Health */
.cr-task-item {
  width: 100%;
  text-align: left;
  padding: 8px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  color: var(--text-primary);
  cursor: pointer;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.cr-task-item:hover { background: var(--panel-hover); border-color: var(--border-strong); }
.cr-task-item.active { background: var(--accent-muted); border-color: var(--accent); }
.cr-task-row { display: flex; justify-content: space-between; align-items: center; gap: 6px; }
.cr-task-id { font-size: 11px; color: var(--info); overflow: hidden; text-overflow: ellipsis; }
.cr-task-obj { font-size: 12px; color: var(--text-secondary); display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }

.cr-path-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  padding: 4px 8px;
  background: var(--panel-inset);
  border: 1px solid var(--border);
  border-radius: 7px;
  font-size: 11px;
}
.cr-file-row {
  display: grid;
  grid-template-columns: 38px minmax(0, 1fr) auto;
  align-items: center;
  gap: 6px;
  width: 100%;
  text-align: left;
  padding: 5px 7px;
  border-radius: 6px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--text-primary);
  cursor: pointer;
  font-size: 12px;
}
.cr-file-row:hover { background: var(--panel-hover); border-color: var(--border); }
.cr-file-kind { font-family: var(--font-mono); font-size: 10px; color: var(--accent-bright); }
.cr-file-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

.cr-qa-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; }

/* Center Column: Live Environment */
.cr-vm-col { overflow: auto; }
.cr-vm-col.is-fullscreen {
  position: fixed;
  inset: 0;
  z-index: 80;
  border-radius: 0;
  padding: 14px;
  background: var(--app-bg);
}
.cr-vm-col.is-detached {
  position: fixed;
  right: 24px;
  bottom: 84px;
  width: min(760px, 72vw);
  height: min(560px, 68vh);
  z-index: 60;
  resize: both;
  overflow: auto;
  box-shadow: 0 18px 42px rgba(0, 0, 0, 0.55);
  border-color: var(--accent);
}
.cr-vm-toolbar { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.cr-vm-stage {
  flex: 1 1 auto;
  min-height: 220px;
  background: #060b10;
  border: 1px solid var(--border);
  border-radius: 8px;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: auto;
  position: relative;
}
.cr-vm-stage img { display: block; max-width: 100%; max-height: 100%; object-fit: contain; }
.cr-vm-stage img.zoom-fill { width: 100%; height: 100%; object-fit: cover; }
.cr-vm-stage img.zoom-100 { max-width: none; max-height: none; width: auto; height: auto; }
.cr-vm-stage img.zoom-125 { max-width: none; max-height: none; width: 125%; height: auto; }
.cr-vm-stage img.zoom-150 { max-width: none; max-height: none; width: 150%; height: auto; }

.cr-history-strip {
  display: flex;
  gap: 8px;
  overflow-x: auto;
  padding: 4px 0;
  min-height: 70px;
}
.cr-thumb {
  flex: 0 0 98px;
  display: flex;
  flex-direction: column;
  gap: 3px;
  padding: 4px;
  border-radius: 7px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  color: var(--text-muted);
  font-size: 10px;
  cursor: pointer;
}
.cr-thumb.active { border-color: var(--accent); color: var(--text-primary); }
.cr-thumb img { width: 100%; height: 48px; object-fit: cover; border-radius: 4px; }

/* Right Column: AI Activity & Logs */
.cr-tabs { display: flex; gap: 4px; flex-wrap: wrap; }
.cr-tab {
  flex: 1 1 auto;
  min-height: 28px;
  padding: 4px 8px;
  border-radius: 7px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  color: var(--text-secondary);
  font-size: 11px;
  font-weight: 600;
  cursor: pointer;
}
.cr-tab.active { background: var(--accent-muted); border-color: var(--accent); color: var(--text-primary); }
.cr-activity-body { flex: 1 1 auto; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 8px; }

#approvals-banner { max-height: 65%; overflow-y: auto; }
.cr-approval-card pre { margin: 0; padding: 8px; background: var(--panel-inset); white-space: pre-wrap; overflow-wrap: anywhere; }
.cr-approval-card {
  padding: 10px;
  border-radius: 8px;
  border: 1px solid rgba(230, 180, 81, 0.55);
  background: rgba(230, 180, 81, 0.08);
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.cr-approval-head { display: flex; justify-content: space-between; align-items: center; }
.cr-approval-summary { margin: 0; font-size: 12px; color: var(--text-primary); }
.cr-check { display: flex; align-items: center; gap: 6px; font-size: 12px; color: var(--warning); }

.cr-trace-item, .cr-plan-step {
  width: 100%;
  text-align: left;
  padding: 8px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  color: var(--text-primary);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.cr-plan-step { cursor: pointer; }
.cr-plan-step.active { border-color: var(--accent); background: var(--accent-muted); }
.cr-trace-head { display: flex; justify-content: space-between; align-items: center; gap: 6px; }
.cr-trace-detail { font-size: 12px; color: var(--text-secondary); word-break: break-word; }

/* Conversational ChatGPT-like Agent Interface */
.cr-chat-pane { display: flex; flex-direction: column; gap: 8px; flex: 1 1 auto; min-height: 0; }
.cr-chat-feed { display: flex; flex-direction: column; gap: 8px; flex: 1 1 auto; min-height: 0; overflow-y: auto; padding-right: 2px; }
.cr-chat-msg {
  padding: 9px 11px;
  border-radius: 10px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.cr-role-operator { background: rgba(20, 157, 240, 0.14); border-color: rgba(20, 157, 240, 0.5); align-self: flex-end; max-width: 92%; }
.cr-role-assistant { background: rgba(53, 212, 122, 0.08); border-color: rgba(53, 212, 122, 0.42); }
.cr-role-adaptation { background: rgba(230, 180, 81, 0.10); border-color: rgba(230, 180, 81, 0.48); }
.cr-role-decision { background: rgba(99, 189, 245, 0.09); border-color: rgba(99, 189, 245, 0.4); }
.cr-role-evidence { background: rgba(16, 185, 129, 0.08); border-color: rgba(16, 185, 129, 0.35); }
.cr-role-status { background: var(--panel-inset); border-color: var(--border); opacity: 0.94; }
.cr-chat-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; font-size: 10px; text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-muted); }
.cr-md-body { font-size: 12.5px; color: var(--text-primary); line-height: 1.48; word-break: break-word; }
.cr-md-body p { margin: 0 0 5px; }
.cr-md-body p:last-child { margin-bottom: 0; }
.cr-md-body ul { margin: 4px 0 4px 16px; padding: 0; }
.cr-md-body code { font-family: var(--font-mono); font-size: 11px; padding: 1px 4px; border-radius: 4px; background: rgba(255,255,255,0.06); }
.cr-md-body a { color: var(--accent-bright); text-decoration: underline; }
.cr-chat-thumbs { display: flex; gap: 6px; flex-wrap: wrap; margin-top: 2px; }
.cr-chat-thumb { display: inline-flex; align-items: center; gap: 5px; padding: 3px 6px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text-secondary); cursor: pointer; font-size: 11px; }
.cr-chat-thumb img { width: 42px; height: 28px; object-fit: cover; border-radius: 3px; }
.cr-steer-form { display: flex; gap: 6px; align-items: center; padding-top: 4px; border-top: 1px solid var(--border); }
.cr-steer-form .cr-input { flex: 1 1 auto; min-width: 0; }

/* Hierarchical Trace & Collapsed Developer Details */
.cr-subtask-card {
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--panel-inset);
  padding: 6px 8px;
}
.cr-subtask-card summary {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  cursor: pointer;
  font-size: 12px;
  font-weight: 600;
  color: var(--text-primary);
}
.cr-subtask-nested { margin-top: 6px; padding-top: 6px; border-top: 1px dashed var(--border); display: flex; flex-direction: column; gap: 6px; }
.cr-dev-details {
  margin-top: 8px;
  border: 1px dashed var(--border-strong);
  border-radius: 8px;
  padding: 6px 8px;
  background: rgba(11, 17, 24, 0.72);
}
.cr-dev-details summary { cursor: pointer; font-size: 11px; font-weight: 700; color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.05em; }

/* Learning & Memory Panel */
.cr-learning-notice {
  padding: 6px 8px;
  border-radius: 7px;
  border: 1px solid rgba(99, 189, 245, 0.35);
  background: rgba(20, 157, 240, 0.08);
  font-size: 11px;
  color: var(--text-secondary);
}
.cr-lesson-card, .cr-skill-card {
  padding: 8px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.cr-skill-group { display: flex; flex-direction: column; gap: 6px; margin-top: 4px; }
.cr-skill-group-title { font-size: 11px; font-weight: 700; color: var(--accent-bright); text-transform: uppercase; letter-spacing: 0.05em; }
.cr-md-preview { padding: 6px 8px; border-radius: 6px; background: var(--app-bg); border: 1px solid rgba(51, 72, 91, 0.55); }

.cr-logs-controls { display: flex; gap: 6px; flex-wrap: wrap; align-items: center; }
.cr-log-row {
  display: grid;
  grid-template-columns: auto auto auto minmax(0, 1fr);
  gap: 6px;
  align-items: baseline;
  padding: 4px 6px;
  border-bottom: 1px solid rgba(51, 72, 91, 0.45);
  font-size: 11px;
}
.cr-log-src { color: var(--info); font-family: var(--font-mono); }
.cr-log-msg { color: var(--text-secondary); word-break: break-word; }

/* Far-right Column: Telemetry */
.cr-tcard {
  padding: 8px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.cr-tcard-head { display: flex; justify-content: space-between; align-items: center; font-size: 11px; font-weight: 700; color: var(--text-secondary); }
.cr-kv { display: flex; justify-content: space-between; align-items: center; gap: 8px; font-size: 12px; }
.cr-kv span { color: var(--text-muted); }
.cr-kv strong { font-family: var(--font-mono); font-size: 11px; color: var(--text-primary); text-align: right; }
.cr-tsource { font-size: 10px; color: var(--text-muted); margin-top: 2px; }

/* Bottom Composer Dock */
.cr-composer-dock {
  background: var(--panel);
  border-top: 1px solid var(--border);
  padding: 8px 12px;
}
.cr-composer-form { display: flex; flex-direction: column; gap: 6px; }
.cr-composer-main { display: flex; gap: 8px; align-items: stretch; }
.cr-composer-input {
  flex: 1 1 auto;
  min-height: 40px;
  max-height: 110px;
  resize: vertical;
  padding: 8px 10px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: var(--panel-inset);
  color: var(--text-primary);
  font-family: inherit;
  font-size: 13px;
}
.cr-composer-meta { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; font-size: 11px; color: var(--text-muted); }
.cr-composer-controls { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.cr-chip { display: inline-flex; align-items: center; gap: 4px; padding: 2px 7px; border-radius: 6px; background: var(--panel-raised); border: 1px solid var(--border); font-size: 11px; color: var(--text-secondary); }
.cr-chip button { background: none; border: none; color: var(--text-muted); cursor: pointer; }

/* Popovers, Toast, Modals */
.cr-popover {
  position: absolute;
  top: 46px;
  right: 10px;
  width: 260px;
  padding: 10px;
  border-radius: 10px;
  border: 1px solid var(--border-strong);
  background: var(--panel-raised);
  box-shadow: 0 12px 28px rgba(0, 0, 0, 0.45);
  z-index: 50;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.cr-toast {
  position: fixed;
  bottom: 92px;
  left: 50%;
  transform: translateX(-50%);
  padding: 8px 14px;
  border-radius: 8px;
  border: 1px solid var(--accent);
  background: var(--panel-raised);
  color: var(--text-primary);
  font-size: 12px;
  z-index: 90;
}
.cr-toast-error { border-color: var(--danger); color: var(--danger); }

.cr-modal-backdrop {
  position: fixed;
  inset: 0;
  background: rgba(5, 9, 14, 0.72);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 20px;
  z-index: 95;
}
.cr-modal {
  width: min(820px, 94vw);
  max-height: 86vh;
  overflow-y: auto;
  padding: 16px;
  border-radius: 10px;
  border: 1px solid var(--border-strong);
  background: var(--panel);
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.cr-gallery-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 10px; }
.cr-gallery-card { border: 1px solid var(--border); border-radius: 8px; padding: 8px; background: var(--panel-inset); display: flex; flex-direction: column; gap: 6px; }
.cr-gallery-card img { width: 100%; height: 130px; object-fit: contain; background: #060b10; border-radius: 4px; }
.cr-gallery-meta { display: flex; justify-content: space-between; align-items: center; font-size: 11px; color: var(--text-muted); }

/* Responsive Switchers */
.cr-inspector-bar, .cr-narrow-rail { display: none; }

@media (max-width: 1279px) {
  #hdr-telemetry-btn { display: none; }
  .cr-brand-title span { display: none; }
}
@media (max-width: 1279px) and (min-width: 960px) {
  .cr-grid {
    grid-template-columns: minmax(230px, 24fr) minmax(380px, 48fr) minmax(260px, 28fr);
  }
  .cr-inspector-bar { display: flex; gap: 6px; margin-bottom: 6px; }
  .cr-grid[data-inspector="activity"] .cr-telemetry-col { display: none; }
  .cr-grid[data-inspector="telemetry"] .cr-activity-col { display: none; }
}

@media (max-width: 959px) {
  .cr-app:not(.cr-app-vm-only) { grid-template-rows: auto auto minmax(0, 1fr) auto; }
  .cr-header { flex-wrap: wrap; gap: 6px; padding: 7px 10px; }
  .cr-header-chips { order: 3; flex: 1 0 100%; }
  .cr-header-actions { flex-wrap: wrap; max-width: 100%; }
  .cr-header-actions .cr-btn { padding-inline: 6px; }
  .cr-app-vm-only { grid-template-rows: auto minmax(0, 1fr); }
  .cr-popover { right: 0; top: calc(100% + 5px); max-width: calc(100vw - 24px); }
  .cr-composer-input { min-width: 0; }
  .cr-composer-main > .cr-btn-row { flex-wrap: nowrap; }
  .cr-narrow-rail { display: flex; gap: 6px; padding: 6px 10px; background: var(--panel); border-bottom: 1px solid var(--border); overflow-x: auto; }
  .cr-grid { grid-template-columns: minmax(0, 1fr); }
  .cr-grid[data-narrow="tasks"] > :not(.cr-left-col) { display: none; }
  .cr-grid[data-narrow="vm"] > :not(.cr-vm-col) { display: none; }
  .cr-grid[data-narrow="activity"] > :not(.cr-activity-col) { display: none; }
  .cr-grid[data-narrow="telemetry"] > :not(.cr-telemetry-col) { display: none; }
  .cr-grid[data-narrow="logs"] > :not(.cr-activity-col) { display: none; }
}

/* The graph and note review each scroll within the existing inspector. */
#activity-learning-pane { flex: 0 0 auto; min-width: 0; }
.cr-activity-body { scrollbar-gutter: stable; }
.cr-activity-col .cr-tabs { overflow-x: auto; flex-shrink: 0; }
.cr-activity-col .cr-tabs .cr-tab { flex-shrink: 0; }
.cr-col, .cr-activity-body { scrollbar-color: var(--border-strong) var(--panel); }
.cr-memory-frame { display: block; width: 100%; height: clamp(255px, 48vh, 550px); border: 1px solid var(--border); border-radius: 9px; background: var(--app-bg); }
.cr-memory-expand { display: block; text-align: right; color: var(--accent-bright); font-size: 12px; padding: 6px 2px; }
.cr-memory-notes { padding: 8px; border: 1px solid var(--border); border-radius: 6px; margin: 4px 0 10px; }
.cr-memory-notes summary { cursor: pointer; color: var(--text-secondary); font-weight: 600; }
.cr-memory-notes[open] summary { margin-bottom: 8px; }
#activity-learning-pane .cr-logs-controls { flex-wrap: wrap; }
#activity-learning-pane .cr-logs-controls > * { min-width: 0; max-width: 100%; }
.kg { overflow: auto; scrollbar-color: var(--border-strong) var(--panel-inset); }
.kg main { max-width: 1160px; margin: auto; padding: 10px; overflow-wrap: anywhere; }
.kg header, .kg form, .kg-row { display: flex; align-items: center; gap: 10px; }
.kg header { padding: 7px 0; margin: -5px 0 5px; flex-wrap: wrap; position: sticky; top: 0; background: var(--app-bg); z-index: 1; }
.kg strong { margin-right: auto; font-size: 14px; }
.kg a { text-decoration: none; color: var(--accent-bright); }
.kg a:hover { text-decoration: underline; }
.kg :focus-visible { outline: 2px solid var(--accent-bright); outline-offset: -2px; }
.kg-grid { display: grid; gap: 12px; grid-template-columns: minmax(0,1fr); }
.kg-grid > div { min-width: 0; }
.kg svg { display: block; width: 100%; border-radius: 8px; background: radial-gradient(#293745 0.75px,transparent 1px) 0 0 / 16px 16px,var(--panel-inset); }
.kg svg path { stroke: #547189; stroke-width: 1.25; }
.kg svg text { font-size: 12px; fill: var(--text-primary); text-anchor: middle; paint-order: stroke; stroke: #0d1721; stroke-width: 3; font-weight: 500; }
.kg svg circle { fill: var(--dot); }
.kg svg .halo { opacity: .23; }
.kg svg a:is(:hover,:focus) .halo { opacity: .55; stroke: white; }
.kg-app { --dot: #57bfff; }
.kg-action, .kg-note { --dot: #e6b451; }
.kg-task { --dot: #a9bac9; }
.kg-layout { --dot: #48dfb0; }
.kg-skill,.kg-workflow { --dot: #c5a6ff; }
.kg article { background: var(--panel); padding: 10px; border-radius: 8px; margin-top: 8px; }
.kg h2 { font-size: 15px; margin: 3px 0; }
.kg p, .kg footer { color: var(--text-secondary); margin: 0; font-size: 12px; }
.kg footer { margin: 16px 0 5px; }
.kg h3, .kg small { text-transform: uppercase; font: 11px var(--font-mono); letter-spacing: .04em; color: var(--dot,var(--text-secondary)); }
.kg h3 { margin: 14px 0 6px; }
.kg input, .kg button { padding: 7px; border-radius: 5px; border: 1px solid var(--border); color: var(--text-primary); background: var(--panel); font: inherit; }
.kg input { min-width: 0; flex: 1; }
.kg button { background: var(--accent-muted); cursor: pointer; }
.kg .kg-row { padding: 9px 4px; border-bottom: 1px solid var(--border); color: var(--text-primary); }
.kg-row span { flex: 1; }
.kg-row small { max-width: 42%; }
.kg-row::before { content: ""; width: 7px; height: 7px; border-radius: 50%; background: var(--dot); }
@media (max-width: 699px) {
  .kg svg { max-height: 62vh; }
  .kg article { padding: 7px 10px; }
  .kg article h2 { display: inline; margin-left: 7px; font-size: 13px; }
  .kg article p { margin-top: 3px; }
}
@media (max-width: 290px) {
  .kg main { padding: 6px; }
  .kg header { gap: 6px; font-size: 11px; }
  .kg strong { font-size: 12px; }
  .kg svg text { font-size: 14px; }
}
@media (min-width: 700px) {
  .kg main { padding: 24px; }
  .kg header { margin-bottom: 24px; }
  .kg strong { font-size: 22px; }
  .kg-grid { grid-template-columns: minmax(0, 1.6fr) minmax(0,1fr); gap: 24px; }
  .kg-grid > div:first-child { position: sticky; top: 8px; align-self: start; }
}

@media (prefers-reduced-motion: reduce) {
  * { transition: none !important; animation: none !important; }
}
"#,
    include_str!("projects.css")
);
