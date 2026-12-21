/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

//! Accounts mobile data usage and enforces the data limit.

use std::path::PathBuf;
use std::sync::Arc;

use gettextrs::gettext;
use phosh_session_services::noti::{self, Noti, NotiManager};
use phosh_session_services::{nm, pms};
use phosh_wwan_common::format_bytes;
use tokio::sync::{Notify, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Duration, Instant, MissedTickBehavior, interval_at};
use zbus::Connection;

use crate::manager::sim_object_path;
use crate::{Database, SimSettings};

/// TODO: poll more often when getting close to limits
const SAMPLE_INTERVAL: Duration = Duration::from_mins(1);
const APP_ID: &str = "mobi.phosh.Wwan";
const MOBILE_SETTINGS_PANEL: &str = "cellular";
const NOTIFICATION_TIMEOUT_MS: i32 = 5000;

pub struct Sampler {
    interface: String,
    iccid: String,
    poke: Arc<Notify>,
    stop_tx: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Sampler {
    #[must_use]
    pub fn start(
        interface: String,
        iccid: String,
        database: Arc<Database>,
        session: Connection,
        network_manager: nm::NetworkManager,
    ) -> Self {
        let poke = Arc::new(Notify::new());
        let (stop_tx, stop_rx) = oneshot::channel();

        let worker = SampleWorker {
            interface: interface.clone(),
            iccid: iccid.clone(),
            database,
            session,
            network_manager,
            noti_manager: None,
            action_listener: JoinSet::new(),
        };
        let task = tokio::spawn(worker.run(stop_rx, Arc::clone(&poke)));

        Self {
            interface,
            iccid,
            poke,
            stop_tx,
            task,
        }
    }

    #[must_use]
    pub fn is_running_for(&self, interface: &str, iccid: &str) -> bool {
        self.interface == interface && self.iccid == iccid && !self.task.is_finished()
    }

    #[must_use]
    pub fn iccid(&self) -> &str {
        &self.iccid
    }

    /// Sample, persist and re-evaluate the limit now, e.g. after a settings change.
    pub fn poke(&self) {
        self.poke.notify_one();
    }

    /// Stop the task after a final sample so no counted bytes are lost.
    pub async fn stop(self) {
        let _ = self.stop_tx.send(());
        if let Err(err) = self.task.await {
            tracing::error!("Sampler task for {} failed: {err}", self.iccid);
        }
    }
}

struct SampleWorker {
    interface: String,
    iccid: String,
    database: Arc<Database>,
    session: Connection,
    network_manager: nm::NetworkManager,
    /// Created when needed
    noti_manager: Option<NotiManager>,
    /// Dropping the `JoinSet` cancels the listener together with the worker.
    action_listener: JoinSet<()>,
}

impl SampleWorker {
    async fn run(mut self, mut stop_rx: oneshot::Receiver<()>, poke: Arc<Notify>) {
        tracing::debug!(
            "Sampling {} for SIM {} every {:?}",
            self.interface,
            self.iccid,
            SAMPLE_INTERVAL
        );

        let mut previous = self.read_counters();
        let mut pending: i64 = 0;

        let mut ticker = interval_at(Instant::now() + SAMPLE_INTERVAL, SAMPLE_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            let stopping = tokio::select! {
                _ = ticker.tick() => false,
                () = poke.notified() => false,
                // `Err` means the `Sampler` was dropped, treat it as a stop as well.
                _ = &mut stop_rx => true,
            };

            self.sample(&mut previous, &mut pending);
            self.persist(&mut pending).await;

            if stopping {
                tracing::debug!("Stopped sampling {} for SIM {}", self.interface, self.iccid);
                break;
            }
            self.enforce_limit().await;
        }
    }

    fn read_counters(&self) -> Option<(u64, u64)> {
        let read = |name: &str| -> std::io::Result<u64> {
            let path: PathBuf = ["/sys/class/net", &self.interface, "statistics", name]
                .iter()
                .collect();
            Ok(std::fs::read_to_string(path)?.trim().parse().unwrap_or(0))
        };

        match (read("rx_bytes"), read("tx_bytes")) {
            (Ok(rx), Ok(tx)) => Some((rx, tx)),
            (Err(err), _) | (_, Err(err)) => {
                // The interface may be going away, NetworkManager will tell us.
                tracing::warn!("Cannot read counters of {}: {err}", self.interface);
                None
            }
        }
    }

    fn sample(&self, previous: &mut Option<(u64, u64)>, pending: &mut i64) {
        let Some(current) = self.read_counters() else {
            return;
        };

        if let Some((prev_rx, prev_tx)) = previous.replace(current) {
            let delta =
                counter_delta(prev_rx, current.0).saturating_add(counter_delta(prev_tx, current.1));
            *pending = pending.saturating_add(i64::try_from(delta).unwrap_or(i64::MAX));
        }
    }

    async fn persist(&self, pending: &mut i64) {
        // No new data, nothing to do
        if *pending <= 0 {
            return;
        }

        if let Err(err) = self.database.add_daily_usage(&self.iccid, *pending) {
            // Keep the bytes, try again on the next sample.
            tracing::error!("Failed to store usage of SIM {}: {err}", self.iccid);
            return;
        }
        tracing::debug!("Stored {} for SIM {}", format_bytes(*pending), self.iccid);
        *pending = 0;

        if let Err(err) = emit_usage_changed(&self.session, &self.iccid).await {
            tracing::warn!("Failed to emit usage change for SIM {}: {err}", self.iccid);
        }
    }

    async fn enforce_limit(&mut self) {
        let settings = match self.database.get_sim_settings(&self.iccid) {
            Ok(settings) if settings.data_limit_enabled => settings,
            Ok(_) => return,
            Err(err) => {
                tracing::error!("Failed to read settings of SIM {}: {err}", self.iccid);
                return;
            }
        };
        let usage = match self.database.get_usage_in_period(
            &self.iccid,
            &settings.usage_period_start_date,
            &settings.usage_period_end_date,
        ) {
            Ok(usage) => usage,
            Err(err) => {
                tracing::error!("Failed to read usage of SIM {}: {err}", self.iccid);
                return;
            }
        };

        let actions = limit_actions(&settings, usage);

        if actions.notify_threshold {
            let sent = self
                .notify(
                    gettext("Mobile data usage threshold reached"),
                    usage,
                    settings.usage_alert_threshold_bytes,
                )
                .await;
            if sent && let Err(err) = self.database.set_threshold_notified(&self.iccid) {
                tracing::error!("Failed to store threshold state: {err}");
            }
        }

        // Notify reached limit and disable mobile data
        if actions.notify_limit {
            let disabled = !actions.disable_data || self.disable_mobile_data().await;
            let notified = self
                .notify(
                    gettext("Mobile data limit reached"),
                    usage,
                    settings.data_limit_bytes,
                )
                .await;
            if disabled
                && notified
                && let Err(err) = self.database.set_limit_notified(&self.iccid)
            {
                tracing::error!("Failed to store limit state: {err}");
            }
        }
    }

    async fn disable_mobile_data(&self) -> bool {
        tracing::debug!("Disabling mobile data for SIM {}", self.iccid);
        // On success NetworkManager reports it and the backend stops us.
        let result = match self.network_manager.proxy().await {
            Ok(proxy) => proxy.set_wwan_enabled(false).await,
            Err(err) => Err(err),
        };
        if let Err(err) = &result {
            tracing::error!("Failed to disable mobile data: {err}");
        }
        result.is_ok()
    }

    async fn notify(&mut self, summary: String, usage: i64, limit: i64) -> bool {
        let Some(manager) = self.notification_manager().await else {
            return false;
        };

        let body = gettext("{usage} of {limit} used")
            .replace("{usage}", &format_bytes(usage))
            .replace("{limit}", &format_bytes(limit));
        let notification = Noti::new()
            .icon("network-cellular-signal-excellent-symbolic")
            .summary(summary)
            .body(body)
            // translator: Label of a button that opens the WWAN panel
            .actions(vec!["open".to_string(), gettext("Open")]);

        match manager
            .notify(notification, Some(NOTIFICATION_TIMEOUT_MS), None)
            .await
        {
            Ok(_) => true,
            Err(err) => {
                tracing::error!("Failed to send notification: {err}");
                false
            }
        }
    }

    async fn notification_manager(&mut self) -> Option<&mut NotiManager> {
        if self.noti_manager.is_none() {
            match NotiManager::new(APP_ID).await {
                Ok(manager) => {
                    let listener = manager.clone();
                    self.action_listener.spawn(async move {
                        if let Err(err) = listener.monitor(handle_notification_event).await {
                            tracing::error!("Notification action monitor failed: {err}");
                        }
                    });
                    self.noti_manager = Some(manager);
                }
                Err(err) => {
                    tracing::error!("Failed to create notification manager: {err}");
                    return None;
                }
            }
        }
        self.noti_manager.as_mut()
    }
}

fn handle_notification_event(event: noti::Event) {
    let noti::Event::ActionInvoked { id, action } = event;
    tracing::debug!("Notification action invoked: id={id}, action={action}");

    if action == "open" {
        tokio::spawn(async {
            let result = match pms::MobileSettingsPanel::new().await {
                Ok(panel) => panel.open_panel(MOBILE_SETTINGS_PANEL, None).await,
                Err(err) => Err(err),
            };
            if let Err(err) = result {
                tracing::error!("Failed to open Mobile Settings panel: {err}");
            }
        });
    }
}

async fn emit_usage_changed(session: &Connection, iccid: &str) -> zbus::Result<()> {
    let path = sim_object_path(iccid);
    let iface_ref = session
        .object_server()
        .interface::<_, crate::Sim>(path.as_str())
        .await?;
    let iface = iface_ref.get().await;
    let emitter = iface_ref.signal_emitter();

    iface.today_usage_changed(emitter).await?;
    iface.this_month_usage_changed(emitter).await?;
    iface.total_usage_changed(emitter).await?;
    iface.usage_in_period_changed(emitter).await?;
    Ok(())
}

/// Bytes counted since `previous`. A smaller value means the interface was
/// re-created and its counters restarted from zero.
fn counter_delta(previous: u64, current: u64) -> u64 {
    if current >= previous {
        current - previous
    } else {
        current
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
struct LimitActions {
    notify_threshold: bool,
    notify_limit: bool,
    disable_data: bool,
}

fn limit_actions(settings: &SimSettings, usage: i64) -> LimitActions {
    if !settings.data_limit_enabled {
        return LimitActions::default();
    }

    let limit_reached = usage >= settings.data_limit_bytes;
    LimitActions {
        // Reaching the limit implies reaching the threshold, only notify once
        notify_threshold: usage >= settings.usage_alert_threshold_bytes
            && !settings.threshold_notified
            && !limit_reached,
        notify_limit: limit_reached && !settings.limit_notified,
        // Once per limit event, so mobile data the user switched on again stays on
        disable_data: limit_reached
            && settings.disable_mobile_data_on_limit
            && !settings.limit_notified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> SimSettings {
        SimSettings {
            data_limit_enabled: true,
            disable_mobile_data_on_limit: false,
            threshold_notified: false,
            limit_notified: false,
            usage_period_start_date: "2026-11-01".into(),
            usage_period_end_date: "2026-11-30".into(),
            data_limit_bytes: 100,
            usage_alert_threshold_bytes: 80,
        }
    }

    #[test]
    fn counter_delta_handles_reset() {
        assert_eq!(counter_delta(10, 25), 15);
        assert_eq!(counter_delta(10, 10), 0);
        // Interface re-created: count what was transferred since.
        assert_eq!(counter_delta(1000, 7), 7);
    }

    #[test]
    fn nothing_below_threshold() {
        assert_eq!(limit_actions(&settings(), 79), LimitActions::default());
    }

    #[test]
    fn threshold_notifies_once() {
        let mut s = settings();
        assert!(limit_actions(&s, 80).notify_threshold);
        s.threshold_notified = true;
        assert!(!limit_actions(&s, 80).notify_threshold);
    }

    #[test]
    fn limit_supersedes_threshold() {
        let a = limit_actions(&settings(), 100);
        assert!(a.notify_limit && !a.notify_threshold);
    }

    #[test]
    fn limit_notifies_and_optionally_disables() {
        let mut s = settings();
        let a = limit_actions(&s, 100);
        assert!(a.notify_limit && !a.disable_data);

        s.disable_mobile_data_on_limit = true;
        let a = limit_actions(&s, 150);
        assert!(a.notify_limit && a.disable_data);

        // Handled once, e.g. the user switched mobile data on again afterwards
        s.limit_notified = true;
        let a = limit_actions(&s, 150);
        assert!(!a.notify_limit && !a.disable_data);
    }

    #[test]
    fn disabled_limit_does_nothing() {
        let mut s = settings();
        s.data_limit_enabled = false;
        assert_eq!(limit_actions(&s, i64::MAX), LimitActions::default());
    }
}
