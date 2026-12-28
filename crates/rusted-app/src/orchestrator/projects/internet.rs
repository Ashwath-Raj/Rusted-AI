//! A single interactive, operator-approved VM internet task. No setting survives
//! restart. The firewall has its own deadline even if the controller disappears.

use super::*;
use rusted_policy::project::{ManualInternetGrant, approve_manual_internet};

const LEASE_SECS: u64 = 90;
const REFRESH: Duration = Duration::from_secs(30);
const RELOAD: &str = "VM internet changed. Refresh the page before continuing.";
const UNCONFIRMED: &str =
    "Could not confirm disconnection. Stop the VM or retry Disconnect and check the host firewall.";
const SETUP: &str = "VM internet needs the current guest helper, a working uplink and the timed host firewall. Check setup.md and restart with the guest attached.";

struct Session {
    grant: ManualInternetGrant,
    guest: Arc<dyn GuestRuntimeClient>,
    unconfirmed: bool,
}

#[derive(Default)]
struct State {
    revision: u64,
    session: Option<Session>,
}

impl State {
    fn close(&mut self) -> Result<()> {
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        self.revision = self.revision.saturating_add(1);
        // Stop renewals even when the host cannot acknowledge revocation.
        session.unconfirmed = true;
        session
            .guest
            .try_set_egress_state(VmNetworkEgressState::Disabled)
            .and_then(|_| session.guest.verify_project_egress(false))
            .map_err(|_| {
                warn!(session=%session.grant.task(), "VM internet denial unconfirmed");
                conflict(UNCONFIRMED)
            })?;
        info!(session=%session.grant.task(), "VM internet disconnected");
        self.session = None;
        Ok(())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[derive(Default)]
pub(in crate::orchestrator) struct Controller(Mutex<State>);

impl Controller {
    pub(super) fn status(&self) -> (u64, Option<GuestInternet>) {
        match self.0.try_lock() {
            Ok(state) => (
                state.revision,
                state.session.as_ref().map(|s| {
                    if s.unconfirmed {
                        GuestInternet::Unconfirmed
                    } else {
                        GuestInternet::Manual
                    }
                }),
            ),
            Err(_) => (0, Some(GuestInternet::Changing)),
        }
    }

    // Only an independently authorized browser run can borrow the connection.
    // Isolated builds and autonomous console tasks require the offline profile.
    pub(in crate::orchestrator) fn owner_for(&self, browser: bool) -> Result<Option<String>> {
        let state = self.0.try_lock().map_err(|_| conflict(RELOAD))?;
        match &state.session {
            None => Ok(None),
            Some(s) if s.unconfirmed => Err(conflict(UNCONFIRMED)),
            Some(s) if browser => Ok(Some(s.grant.task().as_str().to_owned())),
            Some(_) => Err(conflict(
                "Disconnect VM internet before running an isolated guest task. Open VM internet in Projects.",
            )),
        }
    }

    pub(in crate::orchestrator) fn stop(&self) {
        if let Ok(mut state) = self.0.lock() {
            let _ = state.close();
        }
    }

    fn disconnect(&self, rev: u64) -> Result<()> {
        let mut state = self.0.lock().map_err(|_| ApiError::Internal)?;
        if state.revision != rev || state.session.is_none() {
            return Err(conflict(RELOAD));
        }
        state.close()
    }

    fn connect(
        &self,
        service: &ComposedTaskService,
        rev: u64,
        grant: ManualInternetGrant,
    ) -> Result<u64> {
        let mut state = self.0.lock().map_err(|_| ApiError::Internal)?;
        if state.revision != rev
            || state.session.is_some()
            || !service.vm_ready.load(Ordering::Acquire)
            || service.shutting_down.load(Ordering::Acquire)
        {
            return Err(conflict(RELOAD));
        }
        let guest = &service.guest_client;
        guest
            .verify_project_egress(false)
            .map_err(|_| conflict(SETUP))?;
        state.revision = state.revision.checked_add(1).ok_or(ApiError::Internal)?;
        let owner = grant.task().as_str().to_owned();
        // Arm rollback before requesting any change to the host firewall.
        state.session = Some(Session {
            grant,
            guest: guest.clone(),
            unconfirmed: true,
        });
        let opened = guest
            .begin_manual_lease(&owner, LEASE_SECS)
            .and_then(|_| guest.verify_project_egress(true));
        if opened.is_err()
            || !service.vm_ready.load(Ordering::Acquire)
            || service.shutting_down.load(Ordering::Acquire)
        {
            state.close()?;
            return Err(conflict(SETUP));
        }
        state
            .session
            .as_mut()
            .ok_or(ApiError::Internal)?
            .unconfirmed = false;
        info!(session=%owner, "Operator granted public VM internet for this session");
        Ok(state.revision)
    }

    fn maintain(&self, rev: u64, ready: bool) -> bool {
        let Ok(mut state) = self.0.lock() else {
            return false;
        };
        let Some(s) = &state.session else {
            return false;
        };
        if rev != state.revision || s.unconfirmed {
            return false;
        }
        if ready
            && s.guest
                .renew_manual_lease(s.grant.task().as_str(), LEASE_SECS)
                .is_ok()
        {
            return true;
        }
        warn!(session=%s.grant.task(), "VM internet renewal stopped");
        let _ = state.close();
        false
    }
}

impl ComposedTaskService {
    pub(in crate::orchestrator) async fn stop_vm_internet(&self) {
        let controller = self.manual_internet.clone();
        let _ = tokio::task::spawn_blocking(move || controller.stop()).await;
    }

    pub(super) async fn change_vm_internet(
        self: Arc<Self>,
        action: VmInternetAction,
        rev: u64,
    ) -> Result<()> {
        let _gate = self.project_gate.lock().await;
        let controller = self.manual_internet.clone();
        if action == VmInternetAction::Disconnect {
            let result = blocking(move || controller.disconnect(rev)).await;
            if result.is_ok() {
                self.internet_log(
                    "Operator disconnected VM internet. The host firewall confirmed denial.",
                );
            }
            return result;
        }
        if self.shutting_down.load(Ordering::Acquire) || !self.vm_ready.load(Ordering::Acquire) {
            return Err(conflict(
                "Start the Ubuntu VM before granting internet access.",
            ));
        }
        if self.manual_internet.status() != (rev, None) {
            return Err(conflict(RELOAD));
        }
        let _permit = self.try_reserve_all().ok_or_else(|| {
            conflict("Wait for the current task to finish before connecting the VM.")
        })?;
        let grant = approve_manual_internet(
            TaskId::new(new_id("vm-internet")?)?,
            &self.build_policy_context(None),
            action,
            self.guest_client.is_host_firewall_enforced(),
        )
        .map_err(|_| conflict(SETUP))?;
        let timeout = Duration::from_secs(6);
        if !matches!(
            tokio::time::timeout(
                timeout,
                self.guest_client.check_project_account(timeout, true)
            )
            .await,
            Ok(Ok(()))
        ) {
            return Err(conflict(SETUP));
        }
        let worker = self.clone();
        let generation = blocking(move || controller.connect(&worker, rev, grant)).await?;
        self.internet_log("Operator enabled outbound public internet for every VM app. The host firewall confirmed access.");
        let weak = Arc::downgrade(&self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(REFRESH).await;
                let Some(service) = weak.upgrade() else { break };
                let ready = service.vm_ready.load(Ordering::Acquire)
                    && !service.shutting_down.load(Ordering::Acquire);
                let controller = service.manual_internet.clone();
                if !matches!(
                    tokio::task::spawn_blocking(move || controller.maintain(generation, ready))
                        .await,
                    Ok(true)
                ) {
                    break;
                }
            }
        });
        Ok(())
    }

    fn internet_log(&self, message: &str) {
        push_log_entry(
            &self.logs,
            &self.log_seq,
            LogSeverity::Info,
            "policy",
            None,
            message.to_owned(),
        );
    }
}
