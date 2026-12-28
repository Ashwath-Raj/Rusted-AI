//! Matte dark graphite/navy native startup splash HTML for the Tao + Wry shell.
//!
//! Renders immediately before runtime or QEMU startup begins, receives real
//! [`crate::StartupEvent`] updates via `window.__rustedSplashUpdate`, and
//! exposes Retry / Quit IPC controls on failure without fake progress percentages.

pub(crate) const LOCAL_PROJECTS: &str = "rusted-ai://startup/local-projects";

/// Builds the self-contained splash HTML document embedding the official SVG mark.
#[must_use]
pub fn render_splash_html(brand_mark_svg: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>RUSTED AI — Initializing</title>
  <style>
    :root {{
      color-scheme: dark;
      --bg: #0B1118;
      --panel: #121C27;
      --panel-raised: #182532;
      --panel-inset: #0D1721;
      --border: #33485B;
      --border-strong: #50677A;
      --text-primary: #E8F0F7;
      --text-secondary: #A9BAC9;
      --text-muted: #73889B;
      --accent: #149DF0;
      --accent-bright: #26B8FF;
      --success: #35D47A;
      --warning: #E6B451;
      --danger: #F0646B;
      --font-sans: "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      --font-mono: "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    }}
    * {{ box-sizing: border-box; }}
    html, body {{
      height: 100%;
      margin: 0;
      padding: 0;
      background: var(--bg);
      color: var(--text-primary);
      font-family: var(--font-sans);
      font-size: 13px;
      line-height: 1.45;
      overflow: hidden;
    }}
    .sp-shell {{
      height: 100vh;
      display: grid;
      grid-template-rows: auto minmax(0, 1fr) auto;
      padding: 24px 32px;
      gap: 18px;
      max-width: 820px;
      margin: 0 auto;
    }}
    .sp-header {{
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 16px;
      padding-bottom: 14px;
      border-bottom: 1px solid var(--border);
    }}
    .sp-brand {{
      display: flex;
      align-items: center;
      gap: 12px;
    }}
    .sp-mark {{
      width: 34px;
      height: 34px;
      flex: 0 0 auto;
    }}
    .sp-brand-text strong {{
      display: block;
      font-size: 15px;
      letter-spacing: 0.1em;
      font-weight: 700;
    }}
    .sp-brand-text span {{
      display: block;
      font-size: 12px;
      color: var(--text-muted);
    }}
    .sp-pill {{
      padding: 4px 10px;
      border-radius: 999px;
      border: 1px solid var(--border);
      background: var(--panel);
      color: var(--accent-bright);
      font-size: 11px;
      font-weight: 600;
      letter-spacing: 0.04em;
      text-transform: uppercase;
    }}
    .sp-pill.is-error {{
      border-color: rgba(240, 100, 107, 0.55);
      color: var(--danger);
    }}
    .sp-main {{
      display: flex;
      flex-direction: column;
      gap: 14px;
      min-height: 0;
    }}
    .sp-card {{
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 10px;
      padding: 16px 18px;
      display: flex;
      flex-direction: column;
      gap: 10px;
    }}
    .sp-active-title {{
      font-size: 16px;
      font-weight: 700;
      color: var(--text-primary);
      margin: 0;
    }}
    .sp-active-desc {{
      font-size: 12px;
      color: var(--text-secondary);
      margin: 0;
    }}
    .sp-track {{
      position: relative;
      height: 4px;
      border-radius: 999px;
      background: var(--panel-inset);
      border: 1px solid var(--border);
      overflow: hidden;
    }}
    .sp-bar {{
      position: absolute;
      top: 0;
      bottom: 0;
      width: 34%;
      background: linear-gradient(90deg, transparent, var(--accent), var(--accent-bright), transparent);
      animation: sp-slide 1.5s ease-in-out infinite;
    }}
    .sp-track.is-stopped .sp-bar {{
      animation: none;
      width: 100%;
      background: var(--danger);
    }}
    @keyframes sp-slide {{
      0% {{ left: -36%; }}
      100% {{ left: 102%; }}
    }}
    @media (prefers-reduced-motion: reduce) {{
      .sp-bar {{ animation: none; left: 0; width: 100%; opacity: 0.65; }}
    }}
    .sp-stages {{
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 10px;
      padding: 12px 16px;
      overflow-y: auto;
      display: flex;
      flex-direction: column;
      gap: 6px;
    }}
    .sp-stage {{
      display: grid;
      grid-template-columns: 20px minmax(0, 1fr) auto;
      align-items: center;
      gap: 10px;
      padding: 6px 8px;
      border-radius: 7px;
      border: 1px solid transparent;
      font-size: 12px;
      color: var(--text-muted);
    }}
    .sp-stage.is-active {{
      background: var(--panel-raised);
      border-color: var(--border-strong);
      color: var(--text-primary);
      font-weight: 600;
    }}
    .sp-stage.is-done {{
      color: var(--text-secondary);
    }}
    .sp-stage.is-failed {{
      background: rgba(240, 100, 107, 0.1);
      border-color: rgba(240, 100, 107, 0.45);
      color: var(--danger);
    }}
    .sp-dot {{
      width: 10px;
      height: 10px;
      border-radius: 50%;
      border: 1.5px solid var(--border-strong);
      justify-self: center;
    }}
    .sp-stage.is-active .sp-dot {{
      border-color: var(--accent-bright);
      background: var(--accent);
    }}
    .sp-stage.is-done .sp-dot {{
      border-color: var(--success);
      background: var(--success);
    }}
    .sp-stage.is-failed .sp-dot {{
      border-color: var(--danger);
      background: var(--danger);
    }}
    .sp-stage-state {{
      font-family: var(--font-mono);
      font-size: 11px;
      color: var(--text-muted);
    }}
    .sp-stage.is-active .sp-stage-state {{ color: var(--accent-bright); }}
    .sp-stage.is-done .sp-stage-state {{ color: var(--success); }}
    .sp-stage.is-failed .sp-stage-state {{ color: var(--danger); }}
    .sp-error-panel {{
      display: none;
      background: rgba(240, 100, 107, 0.08);
      border: 1px solid rgba(240, 100, 107, 0.5);
      border-radius: 10px;
      padding: 14px 16px;
      flex-direction: column;
      gap: 10px;
    }}
    .sp-error-panel.visible {{ display: flex; }}
    .sp-error-msg {{
      margin: 0;
      font-family: var(--font-mono);
      font-size: 11px;
      color: var(--text-primary);
      background: var(--panel-inset);
      border: 1px solid var(--border);
      border-radius: 6px;
      padding: 8px 10px;
      max-height: 110px;
      overflow-y: auto;
      white-space: pre-wrap;
      word-break: break-word;
    }}
    .sp-actions {{
      display: flex;
      gap: 8px;
      flex-wrap: wrap;
      justify-content: flex-end;
    }}
    .sp-btn {{
      min-height: 38px;
      padding: 8px 15px;
      border-radius: 7px;
      border: 1px solid var(--border);
      background: var(--panel-raised);
      color: var(--text-primary);
      font-family: inherit;
      font-size: 13px;
      font-weight: 600;
      cursor: pointer;
    }}
    .sp-btn:hover {{ border-color: var(--border-strong); }}
    .sp-btn:focus-visible {{ outline: 2px solid var(--accent-bright); outline-offset: 3px; }}
    .sp-btn-primary {{ background: var(--accent-bright); border-color: var(--accent-bright); color: var(--bg); }}
    .sp-btn-primary:hover {{ background: #6ecbff; }}
    .sp-local {{ display: none; text-decoration: none; align-items: center; margin-right: auto; }}
    .sp-stages:has(.is-failed:is([data-stage="3"],[data-stage="4"],[data-stage="5"],[data-stage="6"])) + .sp-error-panel .sp-local {{ display: inline-flex; }}
    @media (max-height: 720px) {{
      .sp-shell {{ padding: 14px 22px; gap: 10px; }}
      .sp-main {{ gap: 10px; }}
      .sp-card {{ padding: 10px 14px; gap: 6px; }}
      .sp-error-msg {{ max-height: 80px; }}
    }}
    .sp-btn-danger {{ border-color: rgba(240, 100, 107, 0.5); color: var(--danger); }}
    .sp-footer {{
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      padding-top: 12px;
      border-top: 1px solid var(--border);
      font-size: 11px;
      color: var(--text-muted);
      font-family: var(--font-mono);
    }}
  </style>
</head>
<body>
  <div class="sp-shell">
    <header class="sp-header">
      <div class="sp-brand">
        <div class="sp-mark">{brand_mark_svg}</div>
        <div class="sp-brand-text">
          <strong>RUSTED AI</strong>
          <span>Autonomous Operations Console</span>
        </div>
      </div>
      <span id="sp-status-pill" class="sp-pill">Initializing</span>
    </header>

    <main class="sp-main">
      <section class="sp-card">
        <h1 id="sp-active-title" class="sp-active-title">Initializing RUSTED AI runtime</h1>
        <p id="sp-active-desc" class="sp-active-desc">Preparing local runtime environment and native console.</p>
        <div id="sp-track" class="sp-track" role="progressbar" aria-label="Startup initialization progress">
          <div class="sp-bar"></div>
        </div>
      </section>

      <section id="sp-stages" class="sp-stages" aria-label="Startup Stages">
        <div class="sp-stage is-active" data-stage="0"><span class="sp-dot"></span><span>1. Initializing RUSTED AI runtime</span><span class="sp-stage-state">ACTIVE</span></div>
        <div class="sp-stage" data-stage="1"><span class="sp-dot"></span><span>2. Loading application configuration</span><span class="sp-stage-state">PENDING</span></div>
        <div class="sp-stage" data-stage="2"><span class="sp-dot"></span><span>3. Initializing Rust services</span><span class="sp-stage-state">PENDING</span></div>
        <div class="sp-stage" data-stage="3"><span class="sp-dot"></span><span>4. Starting QEMU supervisor</span><span class="sp-stage-state">PENDING</span></div>
        <div class="sp-stage" data-stage="4"><span class="sp-dot"></span><span>5. Establishing QMP connection</span><span class="sp-stage-state">PENDING</span></div>
        <div class="sp-stage" data-stage="5"><span class="sp-dot"></span><span>6. Booting isolated Ubuntu guest</span><span class="sp-stage-state">PENDING</span></div>
        <div class="sp-stage" data-stage="6"><span class="sp-dot"></span><span>7. Waiting for authenticated guest SSH</span><span class="sp-stage-state">PENDING</span></div>
        <div class="sp-stage" data-stage="7"><span class="sp-dot"></span><span>8. Initializing the Control Room</span><span class="sp-stage-state">PENDING</span></div>
        <div class="sp-stage" data-stage="8"><span class="sp-dot"></span><span>9. Application ready</span><span class="sp-stage-state">PENDING</span></div>
      </section>

      <section id="sp-error-panel" class="sp-error-panel" role="alert">
        <strong id="sp-error-title">Startup failed</strong>
        <pre id="sp-error-msg" class="sp-error-msg"></pre>
        <div class="sp-actions">
          <a class="sp-btn sp-local" href="{LOCAL_PROJECTS}">Open Projects without guest</a>
          <button type="button" id="sp-retry-btn" class="sp-btn sp-btn-primary">Retry</button>
          <button type="button" id="sp-quit-btn" class="sp-btn sp-btn-danger">Quit</button>
        </div>
      </section>
    </main>

    <footer class="sp-footer">
      <span>Elapsed: <strong id="sp-elapsed">00:00.0</strong></span>
      <span>Execution: Local Loopback (127.0.0.1)</span>
      <span>VM: <strong id="sp-vm-status">Pending</strong></span>
    </footer>
  </div>

  <script>
    (() => {{
      const startedAt = Date.now();
      const elapsedEl = document.getElementById("sp-elapsed");
      const titleEl = document.getElementById("sp-active-title");
      const descEl = document.getElementById("sp-active-desc");
      const pillEl = document.getElementById("sp-status-pill");
      const trackEl = document.getElementById("sp-track");
      const vmEl = document.getElementById("sp-vm-status");
      const errPanel = document.getElementById("sp-error-panel");
      const errTitle = document.getElementById("sp-error-title");
      const errMsg = document.getElementById("sp-error-msg");
      let stopped = false;

      window.setInterval(() => {{
        if (stopped || !elapsedEl) return;
        const ms = Date.now() - startedAt;
        const secs = Math.floor(ms / 1000);
        const mins = String(Math.floor(secs / 60)).padStart(2, "0");
        const rem = String(secs % 60).padStart(2, "0");
        const tenths = Math.floor((ms % 1000) / 100);
        elapsedEl.textContent = `${{mins}}:${{rem}}.${{tenths}}`;
      }}, 100);

      window.__rustedSplashUpdate = (payload) => {{
        if (!payload) return;
        if (payload.reset) {{
          stopped = false;
          errPanel.classList.remove("visible");
          trackEl.classList.remove("is-stopped");
          pillEl.classList.remove("is-error");
          pillEl.textContent = "Initializing";
          document.querySelectorAll(".sp-stage").forEach((row, idx) => {{
            row.className = idx === 0 ? "sp-stage is-active" : "sp-stage";
            const st = row.querySelector(".sp-stage-state");
            if (st) st.textContent = idx === 0 ? "ACTIVE" : "PENDING";
          }});
          return;
        }}
        const idx = Number(payload.stage_index ?? 0);
        const row = document.querySelector(`.sp-stage[data-stage="${{idx}}"]`);
        if (payload.status === "started") {{
          if (titleEl && payload.title) titleEl.textContent = payload.title;
          if (descEl && payload.description) descEl.textContent = payload.description;
          if (row) {{
            row.className = "sp-stage is-active";
            const st = row.querySelector(".sp-stage-state");
            if (st) st.textContent = "ACTIVE";
          }}
        }} else if (payload.status === "completed") {{
          if (row) {{
            row.className = "sp-stage is-done";
            const st = row.querySelector(".sp-stage-state");
            if (st) st.textContent = payload.elapsed_ms != null ? `${{payload.elapsed_ms}}ms` : "DONE";
          }}
        }} else if (payload.status === "skipped") {{
          if (row) {{
            row.className = "sp-stage is-done";
            const st = row.querySelector(".sp-stage-state");
            if (st) st.textContent = "OFFLINE";
          }}
        }} else if (payload.status === "failed") {{
          stopped = true;
          if (row) {{
            row.className = "sp-stage is-failed";
            const st = row.querySelector(".sp-stage-state");
            if (st) st.textContent = "FAILED";
          }}
          if (pillEl) {{
            pillEl.textContent = "Startup Failed";
            pillEl.classList.add("is-error");
          }}
          if (trackEl) trackEl.classList.add("is-stopped");
          if (errTitle) errTitle.textContent = `Failed at stage: ${{payload.title || "Startup"}}`;
          if (errMsg) errMsg.textContent = payload.error || "Unknown startup error";
          if (errPanel) errPanel.classList.add("visible");
        }}
        if (vmEl && payload.vm_status) {{
          vmEl.textContent = payload.vm_status;
        }}
      }};

      const retryBtn = document.getElementById("sp-retry-btn");
      if (retryBtn) {{
        retryBtn.addEventListener("click", () => {{
          if (window.ipc && typeof window.ipc.postMessage === "function") {{
            window.__rustedSplashUpdate({{ reset: true }});
            window.ipc.postMessage(JSON.stringify({{ type: "retry_startup" }}));
          }}
        }});
      }}
      const quitBtn = document.getElementById("sp-quit-btn");
      if (quitBtn) {{
        quitBtn.addEventListener("click", () => {{
          if (window.ipc && typeof window.ipc.postMessage === "function") {{
            window.ipc.postMessage(JSON.stringify({{ type: "quit_app" }}));
          }}
        }});
      }}
    }})();
  </script>
</body>
</html>"##
    )
}

#[cfg(test)]
mod tests {
    use super::{LOCAL_PROJECTS, render_splash_html};
    use crate::{StartupEvent, StartupEventStatus, StartupStage};

    #[test]
    fn splash_html_contains_all_nine_stages_and_controls_without_fake_percentages() {
        let html = render_splash_html("<svg id=\"mark\"></svg>");
        assert!(html.contains("<svg id=\"mark\"></svg>"));
        assert!(html.contains("Autonomous Operations Console"));
        assert!(html.contains("sp-retry-btn"));
        assert!(html.contains(LOCAL_PROJECTS));
        assert!(html.contains("Open Projects without guest"));
        assert!(html.contains("sp-quit-btn"));
        assert!(html.contains("sp-elapsed"));
        assert!(html.contains("sp-slide"));
        assert!(!html.contains("100% complete"));
        for stage in [
            StartupStage::InitializingRuntime,
            StartupStage::LoadingConfig,
            StartupStage::InitializingServices,
            StartupStage::StartingQemu,
            StartupStage::EstablishingQmp,
            StartupStage::BootingGuest,
            StartupStage::WaitingGuestSsh,
            StartupStage::InitializingControlRoom,
            StartupStage::Ready,
        ] {
            assert!(
                html.contains(stage.title()),
                "missing stage title: {}",
                stage.title()
            );
        }
        let ev = StartupEvent::new(StartupStage::LoadingConfig, StartupEventStatus::Started);
        assert_eq!(ev.stage_index, 1);
    }
}
