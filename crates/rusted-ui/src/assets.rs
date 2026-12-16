//! Static Control Room SVG brand mark and progressive-enhancement client script.
//!
//! Served by `rusted-api` on same-origin `/assets/*` routes under strict CSP
//! (`script-src 'self'`, zero inline scripts).

/// Authoritative faceted blue triangular crystal brand mark (`rusted-ai-mark.svg`).
pub const RUSTED_AI_MARK_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96" role="img" aria-labelledby="title desc">
  <title id="title">RUSTED AI mark</title>
  <desc id="desc">Faceted blue triangular crystal mark.</desc>
  <defs>
    <linearGradient id="blue" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="#8BE4FF"/>
      <stop offset=".42" stop-color="#18A9F4"/>
      <stop offset="1" stop-color="#0752BC"/>
    </linearGradient>
    <linearGradient id="edge" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#D2F4FF" stop-opacity=".9"/>
      <stop offset="1" stop-color="#168EF1" stop-opacity=".2"/>
    </linearGradient>
  </defs>
  <path d="M12 20 48 7 84 20 48 88Z" fill="#061A2D" stroke="url(#edge)" stroke-width="2.5" stroke-linejoin="round"/>
  <path d="M12 20 48 7 48 88Z" fill="url(#blue)"/>
  <path d="M48 7 84 20 48 88Z" fill="#0874D3"/>
  <path d="M12 20 84 20 48 34Z" fill="#75DCFF" opacity=".9"/>
  <path d="M12 20 48 34 48 88Z" fill="#0C8CE8" opacity=".45"/>
  <path d="M84 20 48 34 48 88Z" fill="#003E98" opacity=".38"/>
</svg>"##;

/// Same-origin progressive enhancement client script for `/assets/control_room.js`.
pub const CONTROL_ROOM_JS: &str = r##"(() => {
  "use strict";

  const csrfMeta = document.querySelector('meta[name="csrf-token"]');
  const csrfToken = csrfMeta ? csrfMeta.getAttribute("content") || "" : "";

  const state = {
    selectedTaskId: null,
    selectedStepId: null,
    activeActivityTab: "trace",
    activeInspectorTab: "activity",
    activeNarrowTab: "vm",
    vmZoom: "fit",
    vmDetached: false,
    vmFullscreen: false,
    vmOnline: false,
    vmDisplayStatus: "disconnected",
    captureIntervalSecs: 5,
    lastCaptureAtMs: null,
    nextCaptureAtMs: null,
    followLive: true,
    sseHadError: false,
    currentVmPath: "/home/rusted",
    screenshots: [],
    selectedScreenshotId: null,
    logs: [],
    logsPaused: false,
    logsClearedSeq: 0,
    logFilterSeverity: "all",
    logSearch: "",
    sseConnected: false,
    lastHealthOkAt: null,
    uptimeBaseSecs: 0,
    uptimeLoadedAt: Date.now(),
    pendingStopTaskId: null,
    attachments: [],
  };

  function el(id) {
    return document.getElementById(id);
  }

  function esc(str) {
    const d = document.createElement("div");
    d.textContent = str == null ? "" : String(str);
    return d.innerHTML;
  }

  function formatEpoch(secs) {
    if (!secs) return "—";
    const d = new Date(secs * 1000);
    return d.toLocaleTimeString([], { hour12: false });
  }

  function formatDuration(secs) {
    const s = Math.max(0, Math.floor(secs));
    const h = String(Math.floor(s / 3600)).padStart(2, "0");
    const m = String(Math.floor((s % 3600) / 60)).padStart(2, "0");
    const sec = String(s % 60).padStart(2, "0");
    return `${h}:${m}:${sec}`;
  }

  function formatBytes(bytes) {
    if (bytes == null) return "—";
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
  }

  async function apiGet(path) {
    const resp = await fetch(path, { credentials: "same-origin", cache: "no-store" });
    if (!resp.ok) {
      let msg = `HTTP ${resp.status}`;
      try {
        const body = await resp.json();
        if (body && body.message) msg = body.message;
      } catch (_) {}
      throw new Error(msg);
    }
    return resp.json();
  }

  async function apiPost(path, payload) {
    const resp = await fetch(path, {
      method: "POST",
      credentials: "same-origin",
      headers: {
        "Content-Type": "application/json",
        "X-CSRF-Token": csrfToken,
      },
      body: JSON.stringify(payload || {}),
    });
    if (!resp.ok) {
      let msg = `HTTP ${resp.status}`;
      try {
        const body = await resp.json();
        if (body && body.message) msg = body.message;
      } catch (_) {}
      throw new Error(msg);
    }
    return resp.json();
  }

  function setStatusBanner(msg, isError) {
    const banner = el("cr-toast");
    if (!banner) return;
    if (!msg) {
      banner.hidden = true;
      banner.textContent = "";
      return;
    }
    banner.hidden = false;
    banner.className = isError ? "cr-toast cr-toast-error" : "cr-toast";
    banner.textContent = msg;
    window.clearTimeout(setStatusBanner._t);
    setStatusBanner._t = window.setTimeout(() => {
      banner.hidden = true;
    }, 4500);
  }

  function updateConnectionChip() {
    const chip = el("hdr-conn-chip");
    if (!chip) return;
    const label = state.sseConnected ? "System Online" : "Reconnecting";
    chip.textContent = label;
    chip.className = state.sseConnected
      ? "cr-pill cr-pill-ok"
      : "cr-pill cr-pill-warn";
    chip.title = state.lastHealthOkAt
      ? `Last health check: ${new Date(state.lastHealthOkAt).toLocaleTimeString([], { hour12: false })}`
      : "Awaiting health check";
  }

  function updateUptimeLoop() {
    const node = el("hdr-uptime");
    if (node) {
      const elapsed = state.uptimeBaseSecs + Math.floor((Date.now() - state.uptimeLoadedAt) / 1000);
      node.textContent = formatDuration(elapsed);
    }
  }

  async function refreshHealth() {
    try {
      const h = await apiGet("/ui/api/health");
      state.lastHealthOkAt = Date.now();
      state.vmOnline = Boolean(h.vm_ready);
      if (h.display_stream_status) {
        state.vmDisplayStatus = h.display_stream_status;
      } else if (!state.vmOnline) {
        state.vmDisplayStatus = "disconnected";
      }
      if (typeof h.capture_interval_secs === "number" && h.capture_interval_secs > 0) {
        state.captureIntervalSecs = h.capture_interval_secs;
      }
      if (typeof h.last_capture_epoch_secs === "number") {
        const serverLastMs = h.last_capture_epoch_secs * 1000;
        if (!state.lastCaptureAtMs || serverLastMs > state.lastCaptureAtMs) {
          state.lastCaptureAtMs = serverLastMs;
        }
      }
      if (typeof h.next_capture_epoch_secs === "number") {
        const serverNextMs = h.next_capture_epoch_secs * 1000;
        if (!state.nextCaptureAtMs || Math.abs(serverNextMs - state.nextCaptureAtMs) > 1500) {
          state.nextCaptureAtMs = serverNextMs;
        }
      } else if (!state.vmOnline) {
        state.nextCaptureAtMs = null;
      }
      const vmChip = el("hdr-vm-chip");
      if (vmChip) {
        vmChip.textContent = h.vm_ready ? "VM: Ready" : "VM: Offline";
        vmChip.className = h.vm_ready ? "cr-pill cr-pill-ok" : "cr-pill cr-pill-muted";
        vmChip.title = h.vm_ready
          ? "Isolated QEMU/KVM guest reachable"
          : "Guest VM offline or not provisioned";
      }
      const sysHealth = el("left-system-health");
      if (sysHealth) {
        sysHealth.innerHTML = `
          <div class="cr-kv"><span>Service</span><strong>${esc(h.status)}</strong></div>
          <div class="cr-kv"><span>Inference</span><strong>${h.inference_ready ? "Ready" : "Not loaded"}</strong></div>
          <div class="cr-kv"><span>Guest VM</span><strong>${h.vm_ready ? "Ready" : "Offline"}</strong></div>
          <div class="cr-kv"><span>Active / Approvals</span><strong>${h.active_tasks} / ${h.pending_approvals}</strong></div>
        `;
      }
      syncVmActionStates();
      updateConnectionChip();
    } catch (err) {
      const chip = el("hdr-conn-chip");
      if (chip) {
        chip.textContent = "API Error";
        chip.className = "cr-pill cr-pill-danger";
        chip.title = err.message;
      }
    }
  }

  function syncVmActionStates() {
    const vmButtons = document.querySelectorAll("[data-requires-vm='true']");
    vmButtons.forEach((btn) => {
      btn.disabled = !state.vmOnline;
      if (!state.vmOnline) {
        btn.title = "Unavailable: Guest VM is offline";
      } else {
        btn.title = btn.getAttribute("data-default-title") || "";
      }
    });
    const vmBadge = el("vm-env-badge");
    if (vmBadge) {
      if (!state.vmOnline) {
        vmBadge.textContent = "VM Offline";
        vmBadge.className = "cr-badge cr-badge-muted";
      } else if (state.vmDisplayStatus === "live") {
        vmBadge.textContent = "Live Capture";
        vmBadge.className = "cr-badge cr-badge-ok";
      } else if (state.vmDisplayStatus === "connecting") {
        vmBadge.textContent = "Scheduler Starting…";
        vmBadge.className = "cr-badge cr-badge-warn";
      } else if (state.vmDisplayStatus === "capture_failed") {
        vmBadge.textContent = "Capture Failed";
        vmBadge.className = "cr-badge cr-badge-danger";
      } else if (state.vmDisplayStatus === "reconnecting") {
        vmBadge.textContent = "Reconnecting…";
        vmBadge.className = "cr-badge cr-badge-warn";
      } else if (state.vmDisplayStatus === "unavailable") {
        vmBadge.textContent = "Capture Unavailable";
        vmBadge.className = "cr-badge cr-badge-muted";
      } else {
        vmBadge.textContent = "Disconnected";
        vmBadge.className = "cr-badge cr-badge-danger";
      }
    }
    const liveToggleBtn = el("vm-live-toggle-btn");
    if (liveToggleBtn) {
      liveToggleBtn.textContent = state.followLive ? "Pause Live" : "Resume Live";
    }
    updateCaptureCountdown();
  }

  function updateCaptureCountdown() {
    const node = el("vm-capture-countdown");
    if (!node) return;
    if (!state.vmOnline) {
      node.textContent = "VM offline";
      node.className = "cr-badge cr-badge-muted cr-mono";
      return;
    }
    if (state.vmDisplayStatus === "connecting") {
      node.textContent = "Scheduler starting…";
      node.className = "cr-badge cr-badge-warn cr-mono";
      return;
    }
    if (state.vmDisplayStatus === "capture_failed") {
      const secs = state.nextCaptureAtMs
        ? Math.max(1, Math.min(state.captureIntervalSecs, Math.ceil((state.nextCaptureAtMs - Date.now()) / 1000)))
        : state.captureIntervalSecs;
      node.textContent = `Retry in ${secs}s`;
      node.className = "cr-badge cr-badge-danger cr-mono";
      return;
    }
    if (state.vmDisplayStatus !== "live") {
      node.textContent = "Scheduler disconnected";
      node.className = "cr-badge cr-badge-danger cr-mono";
      return;
    }
    if (!state.nextCaptureAtMs) {
      state.nextCaptureAtMs = Date.now() + state.captureIntervalSecs * 1000;
    }
    const remainingMs = state.nextCaptureAtMs - Date.now();
    if (remainingMs <= 0) {
      node.textContent = "Capturing…";
    } else {
      const secs = Math.max(1, Math.min(state.captureIntervalSecs, Math.ceil(remainingMs / 1000)));
      node.textContent = `Next screenshot in ${secs}s`;
    }
    node.className = "cr-badge cr-badge-ok cr-mono";
  }

  async function refreshTelemetry() {
    const body = el("telemetry-body");
    try {
      const t = await apiGet("/ui/api/telemetry");
      state.uptimeBaseSecs = t.host.uptime_secs || 0;
      state.uptimeLoadedAt = Date.now();
      updateUptimeLoop();

      const gpuChip = el("hdr-gpu-chip");
      if (gpuChip) {
        if (t.gpu.state === "live" && t.gpu.vram_used_mib != null) {
          gpuChip.textContent = `GPU: ${t.gpu.vram_used_mib}/${t.gpu.vram_total_mib} MiB`;
          gpuChip.className = "cr-pill cr-pill-accent";
          gpuChip.title = `${t.gpu.name || "GPU"} · ${t.gpu.utilization_percent ?? "?"}% util`;
        } else {
          gpuChip.textContent = "GPU: Unavailable";
          gpuChip.className = "cr-pill cr-pill-muted";
          gpuChip.title = t.gpu.reason || "GPU telemetry unavailable";
        }
      }
      const ramChip = el("hdr-ram-chip");
      if (ramChip) {
        if (t.host.ram_used_mib != null && t.host.ram_total_mib != null) {
          const pct = Math.round((t.host.ram_used_mib / Math.max(1, t.host.ram_total_mib)) * 100);
          ramChip.textContent = `RAM: ${(t.host.ram_used_mib / 1024).toFixed(1)}/${(t.host.ram_total_mib / 1024).toFixed(1)} GiB (${pct}%)`;
          ramChip.className = "cr-pill";
        } else {
          ramChip.textContent = "RAM: Unavailable";
        }
      }

      if (!body) return;
      const hostPct = t.host.ram_total_mib
        ? `${Math.round((t.host.ram_used_mib / t.host.ram_total_mib) * 100)}%`
        : "—";
      const vramPct = t.gpu.vram_total_mib
        ? `${Math.round((t.gpu.vram_used_mib / t.gpu.vram_total_mib) * 100)}%`
        : "—";
      const ageLabel = `Updated ${formatEpoch(t.collected_at_epoch_secs)}`;

      body.innerHTML = `
        <section class="cr-tcard">
          <div class="cr-tcard-head">
            <span>Resource Usage</span>
            <span class="cr-badge cr-badge-${t.host.state === "live" ? "ok" : "muted"}">${esc(t.host.state)}</span>
          </div>
          <div class="cr-kv"><span>Host CPU</span><strong>${t.host.cpu_percent != null ? t.host.cpu_percent.toFixed(1) + "%" : "Sampling…"}</strong></div>
          <div class="cr-kv"><span>Host RAM</span><strong>${t.host.ram_used_mib != null ? `${t.host.ram_used_mib} / ${t.host.ram_total_mib} MiB (${hostPct})` : "Unavailable"}</strong></div>
          <div class="cr-kv"><span>GPU Util</span><strong>${t.gpu.utilization_percent != null ? t.gpu.utilization_percent.toFixed(0) + "%" : "Unavailable"}</strong></div>
          <div class="cr-kv"><span>VRAM</span><strong>${t.gpu.vram_used_mib != null ? `${t.gpu.vram_used_mib} / ${t.gpu.vram_total_mib} MiB (${vramPct})` : "Unavailable"}</strong></div>
          <div class="cr-tsource">Source: ${esc(t.host.source)} · ${ageLabel}</div>
        </section>

        <section class="cr-tcard">
          <div class="cr-tcard-head">
            <span>Temperatures</span>
            <span class="cr-badge cr-badge-${t.gpu.gpu_temp_c != null || t.host.cpu_temp_c != null ? "ok" : "muted"}">${t.gpu.gpu_temp_c != null ? "live" : "partial"}</span>
          </div>
          <div class="cr-kv"><span>GPU Core</span><strong>${t.gpu.gpu_temp_c != null ? t.gpu.gpu_temp_c.toFixed(0) + " °C" : "Unavailable"}</strong></div>
          <div class="cr-kv"><span>CPU (${esc(t.host.cpu_temp_label || "Sensor")})</span><strong>${t.host.cpu_temp_c != null ? t.host.cpu_temp_c.toFixed(1) + " °C" : "Unavailable"}</strong></div>
          <div class="cr-kv"><span>VRAM Temp</span><strong class="cr-muted-val">Unavailable (not exposed)</strong></div>
          <div class="cr-tsource">Source: nvidia-smi / thermal_zone · ${ageLabel}</div>
        </section>

        <section class="cr-tcard">
          <div class="cr-tcard-head">
            <span>Power &amp; Utilization</span>
            <span class="cr-badge cr-badge-${t.gpu.power_draw_w != null ? "ok" : "muted"}">${esc(t.gpu.state)}</span>
          </div>
          <div class="cr-kv"><span>GPU Draw</span><strong>${t.gpu.power_draw_w != null ? t.gpu.power_draw_w.toFixed(1) + " W" : "Unavailable"}</strong></div>
          <div class="cr-kv"><span>CPU Package</span><strong class="cr-muted-val">Unavailable</strong></div>
          <div class="cr-tsource">Source: ${esc(t.gpu.source)} · ${ageLabel}</div>
        </section>

        <section class="cr-tcard">
          <div class="cr-tcard-head">
            <span>Inference Metrics</span>
            <span class="cr-badge cr-badge-${t.inference.state === "live" ? "ok" : "muted"}">${esc(t.inference.activity)}</span>
          </div>
          <div class="cr-kv"><span>Model</span><strong>${esc(t.inference.model_name)}</strong></div>
          <div class="cr-kv"><span>Backend / Ctx</span><strong>${esc(t.inference.backend.toUpperCase())} · ${t.inference.context_length}</strong></div>
          <div class="cr-kv"><span>Last Latency</span><strong>${t.inference.last_ttft_ms != null ? t.inference.last_ttft_ms + " ms" : "—"}</strong></div>
          <div class="cr-kv"><span>Decode Rate</span><strong>${t.inference.last_tokens_per_sec != null ? t.inference.last_tokens_per_sec.toFixed(1) + " tok/s" : "—"}</strong></div>
          <div class="cr-kv"><span>Last Tokens</span><strong>${t.inference.last_prompt_tokens != null ? `${t.inference.last_prompt_tokens} in / ${t.inference.last_completion_tokens} out` : "—"}</strong></div>
          <div class="cr-tsource">Source: ${esc(t.inference.source)} · ${t.inference.last_run_epoch_secs ? "Last run " + formatEpoch(t.inference.last_run_epoch_secs) : "No runs yet"}</div>
        </section>

        <section class="cr-tcard">
          <div class="cr-tcard-head">
            <span>VM Metrics (${esc(t.vm.vm_id)})</span>
            <span class="cr-badge cr-badge-${t.vm.state === "live" ? "ok" : "muted"}">${esc(t.vm.state)}</span>
          </div>
          ${t.vm.state === "live" ? `
            <div class="cr-kv"><span>Guest Load</span><strong>${t.vm.cpu_percent != null ? t.vm.cpu_percent.toFixed(1) + "%" : "—"}</strong></div>
            <div class="cr-kv"><span>Guest RAM</span><strong>${t.vm.ram_used_mib != null ? `${t.vm.ram_used_mib} / ${t.vm.ram_total_mib} MiB` : "—"}</strong></div>
            <div class="cr-kv"><span>Guest Disk</span><strong>${t.vm.disk_used_mib != null ? `${t.vm.disk_used_mib} / ${t.vm.disk_total_mib} MiB` : "—"}</strong></div>
            <div class="cr-kv"><span>Egress</span><strong>${esc(t.vm.network_egress)}</strong></div>
          ` : `
            <p class="cr-unavailable">${esc(t.vm.reason || "Guest VM offline")}</p>
            <div class="cr-kv"><span>Egress Policy</span><strong>${esc(t.vm.network_egress)}</strong></div>
          `}
          <div class="cr-tsource">Source: ${esc(t.vm.source)} · ${ageLabel}</div>
        </section>
      `;
    } catch (err) {
      if (body) {
        body.innerHTML = `<div class="cr-tcard"><p class="cr-error">Telemetry poll error: ${esc(err.message)}</p></div>`;
      }
    }
  }

  async function refreshTasks() {
    const list = el("task-list");
    if (!list) return;
    try {
      const tasks = await apiGet("/ui/api/tasks");
      tasks.sort((a, b) => (b.updated_at_epoch_secs || 0) - (a.updated_at_epoch_secs || 0));
      if (!tasks.length) {
        list.innerHTML = `<div class="cr-empty">No tasks yet. Use the composer below to queue a task.</div>`;
        state.selectedTaskId = null;
        renderTaskActivity(null);
        updateStopButton(null);
        return;
      }
      if (!state.selectedTaskId || !tasks.some((t) => t.task_id === state.selectedTaskId)) {
        state.selectedTaskId = tasks[0].task_id;
      }
      const selectedTask = tasks.find((t) => t.task_id === state.selectedTaskId) || null;
      updateStopButton(selectedTask);

      list.innerHTML = tasks
        .map((t) => {
          const active = t.task_id === state.selectedTaskId ? " active" : "";
          const badge = t.pending_approval_count > 0
            ? `<span class="cr-badge cr-badge-warn">${t.pending_approval_count} approval</span>`
            : `<span class="cr-badge">${esc(t.state)}</span>`;
          return `
            <button type="button" class="cr-task-item${active}" data-task-id="${esc(t.task_id)}">
              <div class="cr-task-row">
                <span class="cr-mono cr-task-id">${esc(t.task_id)}</span>
                ${badge}
              </div>
              <div class="cr-task-obj">${esc(t.objective)}</div>
            </button>
          `;
        })
        .join("");

      list.querySelectorAll(".cr-task-item").forEach((btn) => {
        btn.addEventListener("click", () => {
          state.selectedTaskId = btn.getAttribute("data-task-id");
          state.selectedStepId = null;
          refreshTasks();
          refreshSelectedTask();
        });
      });
      await refreshSelectedTask();
    } catch (err) {
      list.innerHTML = `<div class="cr-empty cr-error">Failed to load tasks: ${esc(err.message)}</div>`;
    }
  }

  function isTerminalState(st) {
    return ["completed", "partially_completed", "failed", "cancelled", "timed_out"].includes(String(st).toLowerCase());
  }

  function updateStopButton(task) {
    const canStop = Boolean(task && !isTerminalState(task.state));
    ["composer-stop-btn", "quick-stop-task"].forEach((id) => {
      const btn = el(id);
      if (!btn) return;
      btn.disabled = !canStop;
      btn.title = canStop
        ? `Stop active task ${task.task_id}`
        : "No active running task to stop";
    });
  }

  async function refreshSelectedTask() {
    if (!state.selectedTaskId) {
      renderTaskActivity(null);
      return;
    }
    try {
      const detail = await apiGet(`/ui/api/tasks/${encodeURIComponent(state.selectedTaskId)}`);
      renderTaskActivity(detail);
    } catch (err) {
      const trace = el("activity-trace-pane");
      if (trace) trace.innerHTML = `<p class="cr-error">Could not load task: ${esc(err.message)}</p>`;
    }
  }

  function renderTaskActivity(detail) {
    const approvalsBox = el("approvals-banner");
    const tracePane = el("activity-trace-pane");
    const planPane = el("activity-plan-pane");
    const reasonPane = el("activity-reasoning-pane");
    if (!detail) {
      if (approvalsBox) approvalsBox.innerHTML = "";
      if (tracePane) tracePane.innerHTML = `<div class="cr-empty">Select or submit a task to view its execution trace.</div>`;
      if (planPane) planPane.innerHTML = `<div class="cr-empty">No plan attached.</div>`;
      if (reasonPane) reasonPane.innerHTML = `<div class="cr-empty">No reasoning summary available yet.</div>`;
      return;
    }

    const pending = (detail.approvals || []).filter((a) => !a.decision);
    if (approvalsBox) {
      if (!pending.length) {
        approvalsBox.innerHTML = "";
      } else {
        approvalsBox.innerHTML = pending
          .map((a) => {
            const req = a.request;
            const highRisk = ["high", "critical"].includes(String(req.risk_tier).toLowerCase());
            return `
              <div class="cr-approval-card" data-approval-id="${esc(req.approval_id)}" data-step-id="${esc(req.step_id)}">
                <div class="cr-approval-head">
                  <strong>Approval Required</strong>
                  <span class="cr-badge cr-badge-danger">${esc(req.risk_tier)}</span>
                </div>
                <p class="cr-approval-summary">${esc(req.action_summary)}</p>
                <div class="cr-mono cr-muted-val">Tool: ${esc(req.tool_name)} · Step: ${esc(req.step_id)}</div>
                <input type="text" class="cr-input cr-approval-note" placeholder="Optional reviewer note" maxlength="512">
                ${highRisk ? `<label class="cr-check"><input type="checkbox" class="cr-approval-confirm"> Confirm high-risk action</label>` : ""}
                <div class="cr-btn-row">
                  <button type="button" class="cr-btn cr-btn-primary cr-approve-btn" data-decision="approve">Approve</button>
                  <button type="button" class="cr-btn cr-btn-danger cr-approve-btn" data-decision="reject">Reject</button>
                </div>
              </div>
            `;
          })
          .join("");

        approvalsBox.querySelectorAll(".cr-approve-btn").forEach((btn) => {
          btn.addEventListener("click", async () => {
            const card = btn.closest(".cr-approval-card");
            const approvalId = card.getAttribute("data-approval-id");
            const stepId = card.getAttribute("data-step-id");
            const decision = btn.getAttribute("data-decision");
            const noteInput = card.querySelector(".cr-approval-note");
            const confirmBox = card.querySelector(".cr-approval-confirm");
            if (decision === "approve" && confirmBox && !confirmBox.checked) {
              setStatusBanner("Confirm high-risk action checkbox before approving.", true);
              return;
            }
            btn.disabled = true;
            try {
              await apiPost(`/ui/api/tasks/${encodeURIComponent(detail.summary.task_id)}/approvals`, {
                approval_id: approvalId,
                step_id: stepId,
                decision,
                reviewer_note: noteInput && noteInput.value.trim() ? noteInput.value.trim() : null,
                confirm_high_or_critical: Boolean(confirmBox && confirmBox.checked),
              });
              setStatusBanner(`Approval ${decision}d.`, false);
              await refreshTasks();
            } catch (err) {
              setStatusBanner(`Approval failed: ${err.message}`, true);
              btn.disabled = false;
            }
          });
        });
      }
    }

    if (tracePane) {
      const chronological = (detail.audit_events || [])
        .slice()
        .sort((a, b) => (a.sequence || 0) - (b.sequence || 0));
      let previousState = null;
      const events = chronological.map((ev) => {
        const fromState = ev.kind === "state_transition" ? previousState : null;
        if (ev.kind === "state_transition") previousState = ev.state;
        return { ...ev, fromState };
      }).reverse();
      if (!events.length) {
        tracePane.innerHTML = `<div class="cr-empty">No audit events recorded yet.</div>`;
      } else {
        tracePane.innerHTML = events
          .map((ev) => {
            const label = ev.kind === "state_transition" ? "State transition" : String(ev.kind).replaceAll("_", " ");
            const transition = ev.kind === "state_transition"
              ? `${ev.fromState ? esc(ev.fromState) + " → " : ""}${esc(ev.state)}`
              : `State: ${esc(ev.state)}`;
            return `
            <article class="cr-trace-item">
              <div class="cr-trace-head">
                <span class="cr-badge">${esc(label)}</span>
                <span class="cr-mono cr-muted-val">#${esc(ev.sequence)}</span>
              </div>
              <div class="cr-trace-detail"><strong>${transition}</strong><br>${esc(ev.summary || "No event details recorded.")}</div>
              ${ev.step_id ? `<div class="cr-tsource">Step: ${esc(ev.step_id)}</div>` : ""}
            </article>
          `;
          })
          .join("");
      }
    }

    if (planPane) {
      if (!detail.plan || !detail.plan.steps || !detail.plan.steps.length) {
        planPane.innerHTML = `<div class="cr-empty">No structured plan attached yet.</div>`;
      } else {
        planPane.innerHTML = detail.plan.steps
          .map((s, idx) => {
            const sel = state.selectedStepId === s.step_id ? " active" : "";
            return `
              <button type="button" class="cr-plan-step${sel}" data-step-id="${esc(s.step_id)}">
                <div class="cr-trace-head">
                  <strong>Step ${idx + 1}: ${esc(s.step_id)}</strong>
                  <span class="cr-badge">${esc(s.status)}</span>
                </div>
                <div class="cr-trace-detail">${esc(s.description)}</div>
                <div class="cr-tsource">Timeout: ${s.timeout_secs}s</div>
              </button>
            `;
          })
          .join("");
        planPane.querySelectorAll(".cr-plan-step").forEach((btn) => {
          btn.addEventListener("click", () => {
            state.selectedStepId = btn.getAttribute("data-step-id");
            renderTaskActivity(detail);
          });
        });
      }
    }

    if (reasonPane) {
      const summary = detail.summary.terminal_summary;
      const relevant = (detail.audit_events || []).filter((e) =>
        ["plan_attached", "tool_proposed", "tool_authorized", "tool_observed", "task_completed", "task_failed"].includes(String(e.kind).toLowerCase())
      );
      reasonPane.innerHTML = `
        <div class="cr-tcard">
          <div class="cr-tcard-head"><span>Task State</span><span class="cr-badge">${esc(detail.summary.state)}</span></div>
          <p class="cr-trace-detail">${summary ? esc(summary) : "No terminal summary yet. Only recorded proposals and observations are shown below."}</p>
        </div>
        ${relevant.length ? relevant.slice(-8).reverse().map((e) => `
          <div class="cr-trace-item">
            <div class="cr-trace-head"><span class="cr-badge">${esc(e.kind)}</span><span class="cr-mono cr-muted-val">${formatEpoch(e.timestamp_epoch_secs)}</span></div>
            <div class="cr-trace-detail">${esc(e.detail)}</div>
          </div>
        `).join("") : `<div class="cr-empty">No action proposals or observations recorded yet.</div>`}
      `;
    }
  }

  async function refreshGuestFiles() {
    const tree = el("vm-files-list");
    const pathEl = el("vm-files-path");
    if (pathEl) pathEl.textContent = state.currentVmPath;
    if (!tree) return;
    if (!state.vmOnline) {
      tree.innerHTML = `<div class="cr-empty">Guest VM offline. File browser unavailable.</div>`;
      return;
    }
    try {
      const res = await apiGet(`/ui/api/vm/files?path=${encodeURIComponent(state.currentVmPath)}`);
      if (!res.entries.length) {
        tree.innerHTML = `<div class="cr-empty">Directory is empty.</div>`;
        return;
      }
      tree.innerHTML = res.entries
        .map((e) => `
          <button type="button" class="cr-file-row" data-path="${esc(e.path)}" data-kind="${esc(e.kind)}">
            <span class="cr-file-kind">${e.kind === "directory" ? "DIR" : e.kind === "symlink" ? "LNK" : "FILE"}</span>
            <span class="cr-file-name">${esc(e.name)}</span>
            <span class="cr-mono cr-muted-val">${e.kind === "directory" ? "" : formatBytes(e.size_bytes)}</span>
          </button>
        `)
        .join("");
      tree.querySelectorAll(".cr-file-row").forEach((row) => {
        row.addEventListener("click", () => {
          const kind = row.getAttribute("data-kind");
          const p = row.getAttribute("data-path");
          if (kind === "directory") {
            state.currentVmPath = p;
            refreshGuestFiles();
          } else {
            setStatusBanner(`Selected guest file: ${p}`, false);
          }
        });
      });
    } catch (err) {
      tree.innerHTML = `<div class="cr-empty cr-error">${esc(err.message)}</div>`;
    }
  }

  async function refreshScreenshots() {
    try {
      const list = await apiGet("/ui/api/vm/screenshots");
      state.screenshots = list || [];
      if (state.followLive && state.screenshots.length) {
        state.selectedScreenshotId = state.screenshots[0].screenshot_id;
      } else if (!state.selectedScreenshotId && state.screenshots.length) {
        state.selectedScreenshotId = state.screenshots[0].screenshot_id;
      }
      renderScreenshotView();
    } catch (_) {}
  }

  function applyLiveScreenshotEvent(entry) {
    if (!entry || !entry.screenshot_id) return;
    if (!state.screenshots.some((s) => s.screenshot_id === entry.screenshot_id)) {
      state.screenshots.unshift(entry);
      if (state.screenshots.length > 100) {
        state.screenshots.length = 100;
      }
    }
    state.vmDisplayStatus = "live";
    const nowMs = Date.now();
    state.lastCaptureAtMs = nowMs;
    state.nextCaptureAtMs = nowMs + state.captureIntervalSecs * 1000;
    if (state.followLive) {
      state.selectedScreenshotId = entry.screenshot_id;
    }
    syncVmActionStates();
    renderScreenshotView();
  }

  function toggleFollowLive() {
    state.followLive = !state.followLive;
    if (state.followLive && state.screenshots.length) {
      state.selectedScreenshotId = state.screenshots[0].screenshot_id;
    }
    syncVmActionStates();
    renderScreenshotView();
  }

  async function clearScreenshotHistory() {
    try {
      await apiPost("/ui/api/vm/screenshots/clear", {});
      state.screenshots = [];
      state.selectedScreenshotId = null;
      renderScreenshotView();
      setStatusBanner("Screenshot history cleared", false);
    } catch (err) {
      setStatusBanner(`Clear history failed: ${err.message}`, true);
    }
  }

  function renderScreenshotView() {
    const img = el("vm-live-img");
    const empty = el("vm-live-empty");
    const meta = el("vm-live-meta");
    const strip = el("vm-history-strip");

    const current = state.screenshots.find((s) => s.screenshot_id === state.selectedScreenshotId)
      || state.screenshots[0]
      || null;

    if (current && img && empty) {
      const url = `/ui/api/vm/screenshots/${encodeURIComponent(current.screenshot_id)}`;
      if (img.getAttribute("data-shot-id") !== current.screenshot_id) {
        img.src = url;
        img.setAttribute("data-shot-id", current.screenshot_id);
      }
      img.hidden = false;
      empty.hidden = true;
      if (meta) {
        const dims = current.width && current.height ? `${current.width}×${current.height} · ` : "";
        const liveLabel = state.followLive ? "Live" : "Paused";
        meta.textContent = `${current.screenshot_id} · ${dims}${formatBytes(current.byte_len)} · ${liveLabel} · Scheduler: ${state.vmDisplayStatus} · ${formatEpoch(current.captured_at_epoch_secs)}`;
      }
    } else if (img && empty) {
      img.hidden = true;
      empty.hidden = false;
      empty.textContent = state.vmOnline
        ? `VM capture scheduler: ${state.vmDisplayStatus}. Waiting for next 5s frame or click Screenshot.`
        : "Guest VM is offline. Live display unavailable.";
      if (meta) meta.textContent = `No screenshot loaded · Scheduler: ${state.vmDisplayStatus}`;
    }

    if (strip) {
      if (!state.screenshots.length) {
        strip.innerHTML = `<div class="cr-empty">No captured screenshots yet.</div>`;
      } else {
        strip.innerHTML = state.screenshots
          .slice(0, 100)
          .map((s) => {
            const active = current && s.screenshot_id === current.screenshot_id ? " active" : "";
            return `
              <button type="button" class="cr-thumb${active}" data-shot-id="${esc(s.screenshot_id)}" title="Captured ${formatEpoch(s.captured_at_epoch_secs)}">
                <img src="/ui/api/vm/screenshots/${encodeURIComponent(s.screenshot_id)}" alt="VM screenshot ${esc(s.screenshot_id)}">
                <span>${formatEpoch(s.captured_at_epoch_secs)}</span>
              </button>
            `;
          })
          .join("");
        strip.querySelectorAll(".cr-thumb").forEach((btn) => {
          btn.addEventListener("click", () => {
            state.followLive = false;
            state.selectedScreenshotId = btn.getAttribute("data-shot-id");
            syncVmActionStates();
            renderScreenshotView();
          });
        });
      }
    }
  }

  async function captureScreenshotNow() {
    try {
      const shot = await apiPost("/ui/api/vm/screenshot", {});
      if (shot && shot.screenshot_id) {
        state.selectedScreenshotId = shot.screenshot_id;
        if (hasNativeIpc) {
          sendNativeIpc({ type: "screenshot_captured", screenshot_id: shot.screenshot_id });
        } else if (vmSyncChannel) {
          vmSyncChannel.postMessage({ type: "screenshot_captured", screenshot_id: shot.screenshot_id });
        }
        await refreshScreenshots();
        setStatusBanner(`Captured ${shot.screenshot_id}`, false);
      }
    } catch (err) {
      setStatusBanner(`Screenshot failed: ${err.message}`, true);
    }
  }

  async function triggerQuickAction(action) {
    try {
      const res = await apiPost("/ui/api/vm/actions", { action });
      setStatusBanner(res.message, !res.ok);
      if (res.screenshot) {
        state.selectedScreenshotId = res.screenshot.screenshot_id;
        await refreshScreenshots();
      }
      await refreshLogs();
    } catch (err) {
      setStatusBanner(`Action failed: ${err.message}`, true);
    }
  }

  async function refreshLogs() {
    try {
      const items = await apiGet("/ui/api/logs?limit=200");
      state.logs = items || [];
      renderLogs();
    } catch (_) {}
  }

  function renderLogs() {
    const box = el("logs-list");
    if (!box) return;
    const q = state.logSearch.trim().toLowerCase();
    const filtered = state.logs.filter((entry) => {
      if (entry.seq <= state.logsClearedSeq) return false;
      if (state.logFilterSeverity !== "all" && entry.severity !== state.logFilterSeverity) return false;
      if (q && !(`${entry.source} ${entry.message} ${entry.task_id || ""}`.toLowerCase().includes(q))) {
        return false;
      }
      return true;
    });
    if (!filtered.length) {
      box.innerHTML = `<div class="cr-empty">No matching log entries.</div>`;
      return;
    }
    box.innerHTML = filtered
      .map((l) => `
        <div class="cr-log-row cr-log-${esc(l.severity)}">
          <span class="cr-mono cr-muted-val">${formatEpoch(l.timestamp_epoch_secs)}</span>
          <span class="cr-badge">${esc(l.severity)}</span>
          <span class="cr-log-src">${esc(l.source)}</span>
          <span class="cr-log-msg">${esc(l.message)}</span>
        </div>
      `)
      .join("");
  }

  function connectSse() {
    const src = new EventSource("/ui/api/events");
    src.onopen = () => {
      const reconnected = state.sseHadError;
      state.sseHadError = false;
      state.sseConnected = true;
      updateConnectionChip();
      if (reconnected) {
        refreshScreenshots();
        refreshHealth();
        refreshTasks();
      }
    };
    src.onerror = () => {
      state.sseHadError = true;
      state.sseConnected = false;
      updateConnectionChip();
    };
    src.addEventListener("control_room_event", (ev) => {
      state.sseConnected = true;
      updateConnectionChip();
      try {
        const envelope = JSON.parse(ev.data || "{}");
        const payload = envelope && envelope.payload ? envelope.payload : envelope;
        if (payload && payload.event === "vm_screenshot_captured" && payload.data) {
          applyLiveScreenshotEvent(payload.data);
          return;
        }
        if (payload && payload.event === "vm_display_status_changed" && payload.data) {
          state.vmDisplayStatus = payload.data.status || "disconnected";
          syncVmActionStates();
          renderScreenshotView();
          return;
        }
      } catch (_) {}
      refreshTasks();
      refreshHealth();
      refreshLogs();
    });
    src.addEventListener("connection_status", () => {
      state.sseConnected = true;
      updateConnectionChip();
      refreshTasks();
      refreshHealth();
      refreshLogs();
    });
  }

  function applyVmZoom(zoom) {
    state.vmZoom = zoom;
    const img = el("vm-live-img");
    if (!img) return;
    img.classList.remove("zoom-fit", "zoom-fill", "zoom-100", "zoom-125", "zoom-150");
    img.classList.add(`zoom-${zoom}`);
  }

  const hasNativeIpc = Boolean(window.ipc && typeof window.ipc.postMessage === "function");
  function sendNativeIpc(payload) {
    if (hasNativeIpc) {
      window.ipc.postMessage(JSON.stringify(payload));
    }
  }

  window.__rustedNotifyVmRestored = () => {
    state.vmDetached = false;
    detachedWindowRef = null;
    const btn = el("vm-detach-btn");
    if (btn) btn.textContent = "Detach";
  };

  window.__rustedNotifyScreenshotCaptured = (shotId) => {
    if (shotId) state.selectedScreenshotId = shotId;
    refreshScreenshots();
  };

  function toggleFullscreen(forceExit) {
    const pane = el("vm-center-pane");
    if (!pane) return;
    const want = forceExit ? false : !state.vmFullscreen;
    state.vmFullscreen = want;
    pane.classList.toggle("is-fullscreen", want);
    if (hasNativeIpc) {
      const target = document.body && document.body.dataset && document.body.dataset.vmWindow ? "vm" : "main";
      sendNativeIpc({ type: "toggle_fullscreen", window: target, fullscreen: want });
    } else if (want && pane.requestFullscreen) {
      pane.requestFullscreen().catch(() => {});
    } else if (!want && document.fullscreenElement && document.exitFullscreen) {
      document.exitFullscreen().catch(() => {});
    }
    const btn = el("vm-fullscreen-btn");
    if (btn) btn.textContent = want ? "Exit Fullscreen" : "Fullscreen";
  }

  const vmSyncChannel = typeof BroadcastChannel !== "undefined"
    ? new BroadcastChannel("rusted_vm_sync")
    : null;
  let detachedWindowRef = null;

  function toggleDetach(forceDock) {
    const pane = el("vm-center-pane");
    const btn = el("vm-detach-btn");
    if (hasNativeIpc) {
      if (forceDock || state.vmDetached) {
        state.vmDetached = false;
        if (btn) btn.textContent = "Detach";
        sendNativeIpc({ type: "restore_vm" });
      } else {
        state.vmDetached = true;
        if (btn) btn.textContent = "Restore VM View";
        sendNativeIpc({ type: "detach_vm" });
      }
      return;
    }
    if (forceDock) {
      state.vmDetached = false;
      if (detachedWindowRef && !detachedWindowRef.closed) {
        detachedWindowRef.close();
      }
      detachedWindowRef = null;
      if (pane) pane.classList.remove("is-detached");
      if (btn) btn.textContent = "Detach";
      return;
    }
    if (state.vmDetached) {
      toggleDetach(true);
      return;
    }
    const win = window.open(
      "/vm-window",
      "rusted_vm_window",
      "width=960,height=640,resizable=yes"
    );
    if (win) {
      detachedWindowRef = win;
      state.vmDetached = true;
      if (btn) btn.textContent = "Restore VM View";
      win.focus();
      const pollClose = window.setInterval(() => {
        if (!detachedWindowRef || detachedWindowRef.closed) {
          window.clearInterval(pollClose);
          state.vmDetached = false;
          detachedWindowRef = null;
          if (btn) btn.textContent = "Detach";
        }
      }, 500);
    } else {
      setStatusBanner("Popup blocked: allow popups on 127.0.0.1:8484 to open detached VM window.", true);
    }
  }

  function wireEvents() {
    document.querySelectorAll("[data-activity-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.activeActivityTab = btn.getAttribute("data-activity-tab");
        document.querySelectorAll("[data-activity-tab]").forEach((b) => {
          b.setAttribute("aria-selected", b === btn ? "true" : "false");
          b.classList.toggle("active", b === btn);
        });
        document.querySelectorAll("[data-activity-pane]").forEach((p) => {
          p.hidden = p.getAttribute("data-activity-pane") !== state.activeActivityTab;
        });
      });
    });

    document.querySelectorAll("[data-inspector-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.activeInspectorTab = btn.getAttribute("data-inspector-tab");
        document.querySelectorAll("[data-inspector-tab]").forEach((b) => {
          b.classList.toggle("active", b === btn);
        });
        const shell = el("cr-console-grid");
        if (shell) shell.setAttribute("data-inspector", state.activeInspectorTab);
      });
    });

    document.querySelectorAll("[data-narrow-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        state.activeNarrowTab = btn.getAttribute("data-narrow-tab");
        document.querySelectorAll("[data-narrow-tab]").forEach((b) => {
          b.classList.toggle("active", b === btn);
        });
        const shell = el("cr-console-grid");
        if (shell) shell.setAttribute("data-narrow", state.activeNarrowTab);
        if (state.activeNarrowTab === "logs") {
          const logsBtn = document.querySelector("[data-activity-tab='logs']");
          if (logsBtn) logsBtn.click();
        }
      });
    });

    const newTaskBtn = el("btn-new-task");
    if (newTaskBtn) {
      newTaskBtn.addEventListener("click", () => {
        const input = el("composer-input");
        if (input) input.focus();
      });
    }

    const composerForm = el("composer-form");
    const composerInput = el("composer-input");
    const composerRun = el("composer-run-btn");
    if (composerForm && composerInput && composerRun) {
      composerInput.addEventListener("keydown", (e) => {
        if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
          e.preventDefault();
          composerForm.requestSubmit();
        }
      });
      composerForm.addEventListener("submit", async (e) => {
        e.preventDefault();
        const objective = composerInput.value.trim();
        if (!objective) {
          setStatusBanner("Task objective must not be empty.", true);
          composerInput.focus();
          return;
        }
        composerRun.disabled = true;
        composerRun.textContent = "Submitting…";
        try {
          const created = await apiPost("/ui/api/tasks", { objective });
          composerInput.value = "";
          state.selectedTaskId = created.task_id;
          setStatusBanner(`Queued ${created.task_id}`, false);
          await refreshTasks();
        } catch (err) {
          setStatusBanner(`Submit failed: ${err.message}`, true);
        } finally {
          composerRun.disabled = false;
          composerRun.textContent = "Run";
        }
      });
    }

    const attachInput = el("composer-attach");
    const attachList = el("composer-attachments");
    if (attachInput && attachList) {
      attachInput.addEventListener("change", () => {
        state.attachments = Array.from(attachInput.files || []).map((f) => f.name);
        attachList.innerHTML = state.attachments
          .map((n, idx) => `<span class="cr-chip">${esc(n)} <button type="button" data-rm="${idx}" aria-label="Remove attachment">×</button></span>`)
          .join("");
        attachList.querySelectorAll("[data-rm]").forEach((b) => {
          b.addEventListener("click", () => {
            state.attachments.splice(Number(b.getAttribute("data-rm")), 1);
            b.closest(".cr-chip").remove();
          });
        });
      });
    }

    const zoomSel = el("vm-zoom-select");
    if (zoomSel) zoomSel.addEventListener("change", () => applyVmZoom(zoomSel.value));
    const shotBtn = el("vm-capture-btn");
    if (shotBtn) shotBtn.addEventListener("click", captureScreenshotNow);
    const liveToggleBtn = el("vm-live-toggle-btn");
    if (liveToggleBtn) liveToggleBtn.addEventListener("click", toggleFollowLive);
    const clearHistBtn = el("vm-clear-history-btn");
    if (clearHistBtn) clearHistBtn.addEventListener("click", clearScreenshotHistory);
    const fsBtn = el("vm-fullscreen-btn");
    if (fsBtn) fsBtn.addEventListener("click", () => toggleFullscreen(false));
    const detachBtn = el("vm-detach-btn");
    if (detachBtn) detachBtn.addEventListener("click", () => toggleDetach(false));

    const restoreMainBtn = el("vm-restore-main-btn");
    if (restoreMainBtn) {
      restoreMainBtn.addEventListener("click", () => {
        if (hasNativeIpc) {
          sendNativeIpc({ type: "restore_vm" });
        } else {
          if (vmSyncChannel) vmSyncChannel.postMessage({ type: "restore" });
          window.close();
        }
      });
    }

    if (vmSyncChannel) {
      vmSyncChannel.addEventListener("message", (ev) => {
        const msg = ev.data || {};
        if (msg.type === "restore") {
          toggleDetach(true);
        } else if (msg.type === "screenshot_captured") {
          state.selectedScreenshotId = msg.screenshot_id || state.selectedScreenshotId;
          refreshScreenshots();
        }
      });
    }

    const viewAllBtn = el("vm-history-all-btn");
    const galleryModal = el("gallery-modal");
    if (viewAllBtn && galleryModal) {
      viewAllBtn.addEventListener("click", () => {
        const grid = el("gallery-modal-grid");
        if (grid) {
          grid.innerHTML = state.screenshots.length
            ? state.screenshots.map((s) => `
              <div class="cr-gallery-card">
                <img src="/ui/api/vm/screenshots/${encodeURIComponent(s.screenshot_id)}" alt="${esc(s.screenshot_id)}">
                <div class="cr-gallery-meta">
                  <span>${esc(s.screenshot_id)} · ${formatEpoch(s.captured_at_epoch_secs)}</span>
                  <a class="cr-btn" href="/ui/api/vm/screenshots/${encodeURIComponent(s.screenshot_id)}" download="${esc(s.screenshot_id)}.png">Export</a>
                </div>
              </div>
            `).join("")
            : `<div class="cr-empty">No screenshots captured yet.</div>`;
        }
        galleryModal.hidden = false;
      });
    }

    const qaMap = {
      "qa-terminal": "open_terminal",
      "qa-browser": "open_browser",
      "qa-screenshot": "capture_screenshot",
      "qa-files": "open_file_manager",
    };
    Object.entries(qaMap).forEach(([id, action]) => {
      const btn = el(id);
      if (btn) btn.addEventListener("click", () => triggerQuickAction(action));
    });

    const vmFilesRefresh = el("vm-files-refresh");
    if (vmFilesRefresh) vmFilesRefresh.addEventListener("click", refreshGuestFiles);
    const vmFilesUp = el("vm-files-up");
    if (vmFilesUp) {
      vmFilesUp.addEventListener("click", () => {
        if (state.currentVmPath !== "/") {
          const parts = state.currentVmPath.split("/").filter(Boolean);
          parts.pop();
          state.currentVmPath = "/" + parts.join("/");
          refreshGuestFiles();
        }
      });
    }

    ["composer-stop-btn", "quick-stop-task"].forEach((id) => {
      const btn = el(id);
      if (btn) {
        btn.addEventListener("click", () => {
          if (!state.selectedTaskId) return;
          state.pendingStopTaskId = state.selectedTaskId;
          const modal = el("confirm-modal");
          const txt = el("confirm-modal-text");
          if (txt) txt.textContent = `Cancel active task ${state.selectedTaskId}?`;
          if (modal) modal.hidden = false;
        });
      }
    });

    const confirmOk = el("confirm-modal-ok");
    if (confirmOk) {
      confirmOk.addEventListener("click", async () => {
        const modal = el("confirm-modal");
        if (modal) modal.hidden = true;
        if (!state.pendingStopTaskId) return;
        try {
          await apiPost(`/ui/api/tasks/${encodeURIComponent(state.pendingStopTaskId)}/cancel`, {});
          setStatusBanner(`Cancelled ${state.pendingStopTaskId}`, false);
          await refreshTasks();
        } catch (err) {
          setStatusBanner(`Cancel failed: ${err.message}`, true);
        }
      });
    }

    document.querySelectorAll("[data-close-modal]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const m = btn.closest(".cr-modal-backdrop");
        if (m) m.hidden = true;
      });
    });

    const logSearch = el("logs-search");
    if (logSearch) {
      logSearch.addEventListener("input", () => {
        state.logSearch = logSearch.value;
        renderLogs();
      });
    }
    const logSev = el("logs-severity");
    if (logSev) {
      logSev.addEventListener("change", () => {
        state.logFilterSeverity = logSev.value;
        renderLogs();
      });
    }
    const logPause = el("logs-pause");
    if (logPause) {
      logPause.addEventListener("click", () => {
        state.logsPaused = !state.logsPaused;
        logPause.textContent = state.logsPaused ? "Resume" : "Pause";
      });
    }
    const logClear = el("logs-clear");
    if (logClear) {
      logClear.addEventListener("click", () => {
        state.logsClearedSeq = state.logs.reduce((m, l) => Math.max(m, l.seq), state.logsClearedSeq);
        renderLogs();
      });
    }
    const logCopy = el("logs-copy");
    if (logCopy) {
      logCopy.addEventListener("click", () => {
        const txt = state.logs
          .filter((l) => l.seq > state.logsClearedSeq)
          .map((l) => `${formatEpoch(l.timestamp_epoch_secs)} [${l.severity}] ${l.source}: ${l.message}`)
          .join("\n");
        if (navigator.clipboard) navigator.clipboard.writeText(txt).catch(() => {});
        setStatusBanner("Copied visible logs to clipboard.", false);
      });
    }

    const refreshBtn = el("hdr-refresh-btn");
    if (refreshBtn) {
      refreshBtn.addEventListener("click", async () => {
        await Promise.all([refreshHealth(), refreshTelemetry(), refreshTasks(), refreshScreenshots(), refreshLogs(), refreshGuestFiles()]);
        setStatusBanner("Control Room refreshed.", false);
      });
    }

    const settingsBtn = el("hdr-settings-btn");
    const settingsPop = el("hdr-settings-pop");
    const profileBtn = el("hdr-profile-btn");
    const profilePop = el("hdr-profile-pop");
    if (settingsBtn && settingsPop) {
      settingsBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        settingsPop.hidden = !settingsPop.hidden;
        if (profilePop) profilePop.hidden = true;
      });
    }
    if (profileBtn && profilePop) {
      profileBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        profilePop.hidden = !profilePop.hidden;
        if (settingsPop) settingsPop.hidden = true;
      });
    }
    document.addEventListener("click", () => {
      if (settingsPop) settingsPop.hidden = true;
      if (profilePop) profilePop.hidden = true;
    });
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape") {
        if (state.vmFullscreen) toggleFullscreen(true);
        document.querySelectorAll(".cr-modal-backdrop").forEach((m) => { m.hidden = true; });
        if (settingsPop) settingsPop.hidden = true;
        if (profilePop) profilePop.hidden = true;
      }
    });
  }

  async function init() {
    wireEvents();
    await Promise.all([
      refreshHealth(),
      refreshTelemetry(),
      refreshTasks(),
      refreshScreenshots(),
      refreshLogs(),
    ]);
    await refreshGuestFiles();
    connectSse();
    window.setInterval(updateUptimeLoop, 1000);
    window.setInterval(updateCaptureCountdown, 250);
    window.setInterval(() => {
      if (!document.hidden) Promise.all([refreshHealth(), refreshTelemetry()]);
    }, 2500);
    window.setInterval(() => {
      if (!document.hidden && !state.logsPaused) refreshLogs();
    }, 3000);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
"##;
