//! Event-driven X11 DAMAGE display observer and coalescing state machine (Features A & B).
//!
//! Runs inside the unprivileged Ubuntu guest (`DISPLAY=:0`) using pure-Rust `x11rb`
//! X11 DAMAGE + RandR notifications. Emits compact newline-delimited JSON events
//! (`DisplayObserverWireEvent`) over stdout — never raw screenshots or polling loops.

use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Reason a guest display change notification was emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayChangeReason {
    /// Initial display geometry reported upon observer connection.
    Initial,
    /// X11 DAMAGE non-empty region update (window redraw, cursor blink, terminal/browser output).
    Damage,
    /// Root window or RandR screen geometry change.
    Resize,
}

/// Compact newline-delimited wire event emitted by `rusted-display-observer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DisplayObserverWireEvent {
    /// Observer connected to the guest X11 display and registered DAMAGE.
    Connected {
        /// Display identifier (for example `:0`).
        display: String,
        /// Current root desktop width in pixels.
        width: u32,
        /// Current root desktop height in pixels.
        height: u32,
    },
    /// Coalesced display change notification ready for host QMP capture.
    Changed {
        /// Monotonic change sequence number.
        seq: u64,
        /// Current root desktop width in pixels.
        width: u32,
        /// Current root desktop height in pixels.
        height: u32,
        /// Number of raw X11 damage/resize events coalesced into this notification.
        region_count: u32,
        /// Primary cause of the change.
        reason: DisplayChangeReason,
    },
    /// Observer disconnected or X11 display closed.
    Disconnected {
        /// Human-readable reason for disconnect.
        reason: String,
    },
}

/// Configuration for coalescing rapid X11 damage bursts and bounding capture rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayObserverConfig {
    /// Trailing debounce window after the most recent damage event (default `125ms`).
    pub trailing_debounce: Duration,
    /// Maximum delay from the first un-emitted damage event before flushing (default `500ms`).
    pub max_coalesce_delay: Duration,
    /// Minimum interval between consecutive emitted change notifications (default `250ms` = max 4 fps).
    pub min_emit_interval: Duration,
}

impl Default for DisplayObserverConfig {
    fn default() -> Self {
        Self {
            trailing_debounce: Duration::from_millis(125),
            max_coalesce_delay: Duration::from_millis(500),
            min_emit_interval: Duration::from_millis(250),
        }
    }
}

/// Coalesced display-change output produced by [`DisplayDamageCoalescer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoalescedDisplayChange {
    /// Monotonic sequence number.
    pub seq: u64,
    /// Current width in pixels.
    pub width: u32,
    /// Current height in pixels.
    pub height: u32,
    /// Number of coalesced raw events.
    pub region_count: u32,
    /// Change reason.
    pub reason: DisplayChangeReason,
}

/// Deterministic state machine that coalesces X11 DAMAGE bursts, preserves small
/// subsequent changes (such as cursor blinks), and enforces a sustained rate ceiling.
#[derive(Debug)]
pub struct DisplayDamageCoalescer {
    config: DisplayObserverConfig,
    width: u32,
    height: u32,
    seq: u64,
    dirty_count: u32,
    pending_reason: Option<DisplayChangeReason>,
    first_dirty_at: Option<Instant>,
    last_dirty_at: Option<Instant>,
    last_emit_at: Option<Instant>,
}

impl DisplayDamageCoalescer {
    /// Creates a new coalescer with initial root display dimensions.
    #[must_use]
    pub fn new(config: DisplayObserverConfig, width: u32, height: u32) -> Self {
        Self {
            config,
            width,
            height,
            seq: 0,
            dirty_count: 0,
            pending_reason: None,
            first_dirty_at: None,
            last_dirty_at: None,
            last_emit_at: None,
        }
    }

    /// Records one or more X11 damage notifications at `now`.
    pub fn on_damage(&mut self, now: Instant, count: u32) {
        let added = count.max(1);
        self.dirty_count = self.dirty_count.saturating_add(added);
        if self.pending_reason.is_none() {
            self.pending_reason = Some(DisplayChangeReason::Damage);
        }
        if self.first_dirty_at.is_none() {
            self.first_dirty_at = Some(now);
        }
        self.last_dirty_at = Some(now);
    }

    /// Records a root display resize event at `now`.
    pub fn on_resize(&mut self, now: Instant, width: u32, height: u32) {
        if width == self.width && height == self.height && self.dirty_count == 0 {
            return;
        }
        self.width = width;
        self.height = height;
        self.dirty_count = self.dirty_count.saturating_add(1);
        self.pending_reason = Some(DisplayChangeReason::Resize);
        if self.first_dirty_at.is_none() {
            self.first_dirty_at = Some(now);
        }
        self.last_dirty_at = Some(now);
    }

    /// Returns whether there are un-emitted display changes pending.
    #[must_use]
    pub const fn has_pending(&self) -> bool {
        self.dirty_count > 0
    }

    /// Returns the earliest [`Instant`] at which the pending burst may be emitted.
    #[must_use]
    pub fn next_emit_at(&self) -> Option<Instant> {
        let first = self.first_dirty_at?;
        let last = self.last_dirty_at?;
        let debounce_target = last + self.config.trailing_debounce;
        let max_delay_target = first + self.config.max_coalesce_delay;
        let burst_ready = if debounce_target <= max_delay_target {
            debounce_target
        } else {
            max_delay_target
        };
        let rate_ready = self
            .last_emit_at
            .map_or(burst_ready, |prev| prev + self.config.min_emit_interval);
        Some(if burst_ready >= rate_ready {
            burst_ready
        } else {
            rate_ready
        })
    }

    /// Emits a [`CoalescedDisplayChange`] if a pending burst has settled and the rate
    /// ceiling permits emission at `now`.
    pub fn poll_emit(&mut self, now: Instant) -> Option<CoalescedDisplayChange> {
        let ready_at = self.next_emit_at()?;
        if now < ready_at {
            return None;
        }
        let reason = self
            .pending_reason
            .take()
            .unwrap_or(DisplayChangeReason::Damage);
        let region_count = self.dirty_count;
        self.dirty_count = 0;
        self.first_dirty_at = None;
        self.last_dirty_at = None;
        self.last_emit_at = Some(now);
        self.seq = self.seq.saturating_add(1);
        Some(CoalescedDisplayChange {
            seq: self.seq,
            width: self.width,
            height: self.height,
            region_count,
            reason,
        })
    }
}

enum RawX11Signal {
    Damage,
    Resize { width: u32, height: u32 },
    Disconnected(String),
}

/// Connects to `display` via `x11rb`, subscribes to root X11 DAMAGE (`NonEmpty`) and
/// RandR screen-change events, and forwards coalesced [`DisplayObserverWireEvent`]s to `emit`.
///
/// Fails clearly if the X11 display or DAMAGE extension is unavailable.
pub fn run_x11_damage_observer<F>(
    display: &str,
    config: DisplayObserverConfig,
    mut emit: F,
) -> Result<(), String>
where
    F: FnMut(DisplayObserverWireEvent) -> Result<(), String>,
{
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::damage::{self, ConnectionExt as DamageExt};
    use x11rb::protocol::randr::{self, ConnectionExt as RandrExt};
    use x11rb::protocol::xproto::{self, ConnectionExt as XprotoExt};

    let (conn, screen_num) = x11rb::connect(Some(display))
        .map_err(|err| format!("failed connecting to X11 display '{display}': {err}"))?;
    let screen = conn
        .setup()
        .roots
        .get(screen_num)
        .ok_or_else(|| format!("missing X11 screen {screen_num} on '{display}'"))?;
    let root = screen.root;
    let init_w = u32::from(screen.width_in_pixels);
    let init_h = u32::from(screen.height_in_pixels);

    // Verify DAMAGE extension is available.
    let damage_ver = conn
        .damage_query_version(1, 1)
        .map_err(|err| format!("X11 DAMAGE extension request failed: {err}"))?
        .reply()
        .map_err(|err| format!("X11 DAMAGE extension unavailable on '{display}': {err}"))?;
    if damage_ver.major_version < 1 {
        return Err(format!(
            "unsupported X11 DAMAGE version {}.{}",
            damage_ver.major_version, damage_ver.minor_version
        ));
    }

    let damage_id = conn
        .generate_id()
        .map_err(|err| format!("failed allocating X11 damage id: {err}"))?;
    conn.damage_create(damage_id, root, damage::ReportLevel::NON_EMPTY)
        .map_err(|err| format!("failed creating X11 DAMAGE handle on root: {err}"))?;

    // Watch root window resizes and RandR screen changes if available.
    let _ = conn.change_window_attributes(
        root,
        &xproto::ChangeWindowAttributesAux::new().event_mask(
            xproto::EventMask::STRUCTURE_NOTIFY | xproto::EventMask::SUBSTRUCTURE_NOTIFY,
        ),
    );
    if conn.randr_query_version(1, 2).is_ok() {
        let _ = conn.randr_select_input(root, randr::NotifyMask::SCREEN_CHANGE);
    }
    conn.flush()
        .map_err(|err| format!("failed flushing X11 observer setup: {err}"))?;

    emit(DisplayObserverWireEvent::Connected {
        display: display.to_string(),
        width: init_w,
        height: init_h,
    })?;

    let (tx, rx) = mpsc::channel::<RawX11Signal>();
    let conn = std::sync::Arc::new(conn);
    let reader_conn = std::sync::Arc::clone(&conn);
    std::thread::spawn(move || {
        loop {
            match reader_conn.wait_for_event() {
                Ok(Event::DamageNotify(_)) => {
                    if tx.send(RawX11Signal::Damage).is_err() {
                        break;
                    }
                }
                Ok(Event::ConfigureNotify(ev)) if ev.window == root => {
                    if tx
                        .send(RawX11Signal::Resize {
                            width: u32::from(ev.width),
                            height: u32::from(ev.height),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(Event::RandrScreenChangeNotify(ev)) => {
                    if tx
                        .send(RawX11Signal::Resize {
                            width: u32::from(ev.width),
                            height: u32::from(ev.height),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    let _ = tx.send(RawX11Signal::Disconnected(err.to_string()));
                    break;
                }
            }
        }
    });

    let mut coalescer = DisplayDamageCoalescer::new(config, init_w, init_h);
    loop {
        let now = Instant::now();
        if let Some(change) = coalescer.poll_emit(now) {
            // Acknowledge/subtract accumulated damage so the next change is observable.
            if let Err(reason_err) = conn
                .damage_subtract(damage_id, x11rb::NONE, x11rb::NONE)
                .map_err(|err| err.to_string())
                .and_then(|cookie| cookie.check().map_err(|err| err.to_string()))
            {
                let reason = format!("X11 damage_subtract failed: {reason_err}");
                let _ = emit(DisplayObserverWireEvent::Disconnected {
                    reason: reason.clone(),
                });
                return Err(reason);
            }
            emit(DisplayObserverWireEvent::Changed {
                seq: change.seq,
                width: change.width,
                height: change.height,
                region_count: change.region_count,
                reason: change.reason,
            })?;
        }

        let wait_result = match coalescer.next_emit_at() {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                rx.recv_timeout(wait)
            }
            None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };

        match wait_result {
            Ok(RawX11Signal::Damage) => {
                coalescer.on_damage(Instant::now(), 1);
                while let Ok(sig) = rx.try_recv() {
                    match sig {
                        RawX11Signal::Damage => coalescer.on_damage(Instant::now(), 1),
                        RawX11Signal::Resize { width, height } => {
                            coalescer.on_resize(Instant::now(), width, height);
                        }
                        RawX11Signal::Disconnected(reason) => {
                            let _ = emit(DisplayObserverWireEvent::Disconnected {
                                reason: reason.clone(),
                            });
                            return Err(reason);
                        }
                    }
                }
            }
            Ok(RawX11Signal::Resize { width, height }) => {
                coalescer.on_resize(Instant::now(), width, height);
            }
            Ok(RawX11Signal::Disconnected(reason)) => {
                let _ = emit(DisplayObserverWireEvent::Disconnected {
                    reason: reason.clone(),
                });
                return Err(reason);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let reason = "X11 event reader channel closed".to_string();
                let _ = emit(DisplayObserverWireEvent::Disconnected {
                    reason: reason.clone(),
                });
                return Err(reason);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescer_emits_nothing_without_damage_or_resize() {
        let cfg = DisplayObserverConfig::default();
        let mut c = DisplayDamageCoalescer::new(cfg, 1280, 800);
        let t0 = Instant::now();
        assert!(!c.has_pending());
        assert!(c.next_emit_at().is_none());
        assert!(c.poll_emit(t0).is_none());
        assert!(c.poll_emit(t0 + Duration::from_secs(10)).is_none());
    }

    #[test]
    fn coalescer_merges_rapid_damage_burst_with_trailing_debounce()
    -> Result<(), Box<dyn std::error::Error>> {
        let cfg = DisplayObserverConfig {
            trailing_debounce: Duration::from_millis(120),
            max_coalesce_delay: Duration::from_millis(500),
            min_emit_interval: Duration::from_millis(250),
        };
        let mut c = DisplayDamageCoalescer::new(cfg, 1280, 800);
        let t0 = Instant::now();

        c.on_damage(t0, 1);
        c.on_damage(t0 + Duration::from_millis(30), 1);
        c.on_damage(t0 + Duration::from_millis(60), 1);

        // Before trailing debounce (60 + 120 = 180ms), nothing is emitted yet.
        assert!(c.poll_emit(t0 + Duration::from_millis(150)).is_none());

        // At 180ms, one coalesced event is emitted covering all 3 rapid events.
        let ev = c
            .poll_emit(t0 + Duration::from_millis(180))
            .ok_or("coalesced burst should emit after debounce")?;
        assert_eq!(ev.seq, 1);
        assert_eq!(ev.region_count, 3);
        assert_eq!(ev.reason, DisplayChangeReason::Damage);
        assert!(!c.has_pending());
        Ok(())
    }

    #[test]
    fn coalescer_preserves_subsequent_cursor_blink_and_enforces_rate_ceiling()
    -> Result<(), Box<dyn std::error::Error>> {
        let cfg = DisplayObserverConfig {
            trailing_debounce: Duration::from_millis(100),
            max_coalesce_delay: Duration::from_millis(500),
            min_emit_interval: Duration::from_millis(250),
        };
        let mut c = DisplayDamageCoalescer::new(cfg, 1280, 800);
        let t0 = Instant::now();

        c.on_damage(t0, 1);
        let first = c
            .poll_emit(t0 + Duration::from_millis(100))
            .ok_or("first")?;
        assert_eq!(first.seq, 1);

        // Small cursor blink arrives 50ms later; debounce finishes at t0+250ms,
        // and rate ceiling (t0+100 + 250 = t0+350ms) delays emission until t0+350ms.
        c.on_damage(t0 + Duration::from_millis(150), 1);
        assert!(c.poll_emit(t0 + Duration::from_millis(260)).is_none());
        let second = c
            .poll_emit(t0 + Duration::from_millis(350))
            .ok_or("second independent blink should emit after rate ceiling")?;
        assert_eq!(second.seq, 2);
        assert_eq!(second.region_count, 1);
        Ok(())
    }

    #[test]
    fn coalescer_tracks_resize_dimensions() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = DisplayObserverConfig::default();
        let mut c = DisplayDamageCoalescer::new(cfg, 1280, 800);
        let t0 = Instant::now();
        c.on_resize(t0, 1920, 1080);
        let ev = c
            .poll_emit(t0 + cfg.trailing_debounce)
            .ok_or("resize should emit")?;
        assert_eq!(ev.width, 1920);
        assert_eq!(ev.height, 1080);
        assert_eq!(ev.reason, DisplayChangeReason::Resize);
        Ok(())
    }

    #[test]
    fn unavailable_x11_display_fails_clearly() -> Result<(), Box<dyn std::error::Error>> {
        let Err(err) =
            run_x11_damage_observer(":999", DisplayObserverConfig::default(), |_| Ok(()))
        else {
            return Err("nonexistent X11 display must fail clearly".into());
        };
        assert!(err.contains(":999") || err.contains("X11"));
        Ok(())
    }
}
