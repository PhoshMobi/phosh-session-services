/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::sync::Arc;

use futures_lite::stream::StreamExt;
use phosh_session_services::mm::MmEvent;
use phosh_session_services::{mm, nm};
use tokio::sync::{Mutex, RwLock, broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Duration, sleep};
use zbus::{Connection, Result};

use crate::limit_monitor::{LimitDbRequest, LimitMonitor, LimitStatus};
use crate::traffic_monitor::{TrafficDbRequest, TrafficMonitor};
use crate::{Database, Manager, Modem, Sim, SimDbRequest, SimEvent, State};

const MANAGER_PATH: &str = "/mobi/phosh/Wwan";
const SIM_PATH_PREFIX: &str = "/mobi/phosh/Wwan/Sim";

enum ManagerProperty {
    NetworkingEnabled,
    WwanHardwareEnabled,
    WwanEnabled,
    TotalSimSlots,
    TotalInsertedSim,
    TotalPhysicalSim,
    TotalEsim,
    TotalModem,
    CurrentSimIccid,
}

pub struct Backend {
    session_bus_connection: Connection,
    modem_manager: mm::ModemManager,
    network_manager: nm::NetworkManager,
    state: Arc<RwLock<State>>,
    database: Arc<Database>,
    sim_event_tx: broadcast::Sender<SimEvent>,
    sim_db_tx: mpsc::Sender<SimDbRequest>,
    sim_db_rx: Mutex<mpsc::Receiver<SimDbRequest>>,

    traffic_tx: mpsc::Sender<TrafficDbRequest>,
    traffic_rx: Mutex<Option<mpsc::Receiver<TrafficDbRequest>>>,
    traffic_shutdown_tx: Mutex<Option<mpsc::Sender<()>>>,
    traffic_task: Mutex<Option<JoinHandle<()>>>,
    traffic_retry_stop_tx: Mutex<Option<watch::Sender<bool>>>,
    current_traffic: Mutex<Option<(String, String)>>,

    limit_tx: mpsc::Sender<LimitDbRequest>,
    limit_rx: Mutex<Option<mpsc::Receiver<LimitDbRequest>>>,
    limit_task: Mutex<Option<JoinHandle<()>>>,
    current_iccid: Mutex<Option<String>>,
}

#[allow(clippy::missing_errors_doc, clippy::too_many_lines)]
impl Backend {
    pub async fn new(
        state: Arc<RwLock<State>>,
        database: Arc<Database>,
        session_bus_connection: Connection,
    ) -> zbus::Result<Self> {
        let (tx, _) = broadcast::channel(16);
        let (sim_db_tx, sim_db_rx) = mpsc::channel(32);
        let (traffic_tx, traffic_rx) = mpsc::channel(16);
        let (limit_tx, limit_rx) = mpsc::channel(16);
        let modem_manager = mm::ModemManager::new().await?;
        let network_manager = nm::NetworkManager::new().await?;

        Ok(Self {
            session_bus_connection,
            modem_manager,
            network_manager,
            state,
            database,
            sim_event_tx: tx,
            sim_db_tx,
            sim_db_rx: Mutex::new(sim_db_rx),
            traffic_tx,
            traffic_rx: Mutex::new(Some(traffic_rx)),
            traffic_shutdown_tx: Mutex::new(None),
            traffic_task: Mutex::new(None),
            traffic_retry_stop_tx: Mutex::new(None),
            current_traffic: Mutex::new(None),
            limit_tx,
            limit_rx: Mutex::new(Some(limit_rx)),
            limit_task: Mutex::new(None),
            current_iccid: Mutex::new(None),
        })
    }

    async fn clear_current_connection(&self) {
        let current_sim_changed = {
            let mut state = self.state.write().await;
            let changed = state.current_sim.is_some();
            state.current_interface = None;
            state.current_sim = None;
            changed
        };

        if current_sim_changed
            && let Err(err) = self
                .emit_manager_properties_changed(&[ManagerProperty::CurrentSimIccid])
                .await
        {
            tracing::error!("Failed to emit CurrentSimIccid changed signal: {err}");
        }

        self.stop_traffic_monitor().await;
        self.stop_limit_monitor().await;
    }

    async fn emit_manager_properties_changed(
        &self,
        changed_properties: &[ManagerProperty],
    ) -> zbus::Result<()> {
        let server = self.session_bus_connection.object_server();
        let iface_ref = server.interface::<_, Manager>(MANAGER_PATH).await?;
        let iface = iface_ref.get().await;
        let emitter = iface_ref.signal_emitter();

        for property in changed_properties {
            match property {
                ManagerProperty::NetworkingEnabled => {
                    iface.networking_enabled_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted NetworkingEnabled changed signal");
                }
                ManagerProperty::WwanHardwareEnabled => {
                    iface
                        .wwan_hardware_enabled_changed(&emitter.clone())
                        .await?;
                    tracing::info!("Emitted WwanHardwareEnabled changed signal");
                }
                ManagerProperty::WwanEnabled => {
                    iface.wwan_enabled_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted WwanEnabled changed signal");
                }
                ManagerProperty::TotalSimSlots => {
                    iface.total_sim_slots_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted TotalSimSlots changed signal");
                }
                ManagerProperty::TotalInsertedSim => {
                    iface.total_inserted_sim_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted TotalInsertedSim changed signal");
                }
                ManagerProperty::TotalPhysicalSim => {
                    iface.total_physical_sim_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted TotalPhysicalSim changed signal");
                }
                ManagerProperty::TotalEsim => {
                    iface.total_esim_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted TotalEsim changed signal");
                }
                ManagerProperty::TotalModem => {
                    iface.total_modem_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted TotalModem changed signal");
                }
                ManagerProperty::CurrentSimIccid => {
                    iface.current_sim_iccid_changed(&emitter.clone()).await?;
                    tracing::info!("Emitted CurrentSimIccid changed signal");
                }
            }
        }

        Ok(())
    }

    async fn emit_sim_usage_properties_changed(&self, iccid: &str) -> zbus::Result<()> {
        let path = format!("{SIM_PATH_PREFIX}/{iccid}");

        let server = self.session_bus_connection.object_server();
        let iface_ref = server.interface::<_, Sim>(path.as_str()).await?;
        let iface = iface_ref.get_mut().await;
        let emitter = iface_ref.signal_emitter();

        iface.today_usage_changed(&emitter.clone()).await?;
        iface.this_month_usage_changed(&emitter.clone()).await?;
        iface.total_usage_changed(&emitter.clone()).await?;
        iface.usage_in_period_changed(&emitter.clone()).await?;

        tracing::info!(iccid, "Emitted SIM usage property changed signal");

        Ok(())
    }

    async fn stop_traffic_monitor(&self) {
        if let Some(tx) = self.traffic_retry_stop_tx.lock().await.take() {
            let _ = tx.send(true);
        }

        if let Some(shutdown_tx) = self.traffic_shutdown_tx.lock().await.take() {
            let _ = shutdown_tx.send(()).await;
        }

        // wait for acculmulated bytes to flush
        {
            let mut task = self.traffic_task.lock().await;
            if let Some(handle) = task.take() {
                if let Err(err) = handle.await {
                    tracing::error!("Traffic monitor task join error: {}", err);
                } else {
                    tracing::info!("Stopped traffic monitor cleanly");
                }
            }
        }

        let mut current = self.current_traffic.lock().await;
        *current = None;
    }

    async fn stop_limit_monitor(&self) {
        {
            let mut task = self.limit_task.lock().await;
            if let Some(handle) = task.take() {
                handle.abort();
                tracing::info!("Stopped limit monitor");
            }
        }

        let mut current = self.current_iccid.lock().await;
        *current = None;
    }

    async fn update_limit_monitor(&self, iccid: Option<String>) {
        {
            let state = self.state.read().await;
            if state.current_interface.is_none() {
                tracing::info!("gsm is not used for internet");
                self.stop_limit_monitor().await;
                return;
            }
        }

        let Some(iccid) = iccid else {
            tracing::info!("No active SIM, stopping limit monitor");
            self.stop_limit_monitor().await;
            return;
        };

        // make sure this SIM is currently providing the connection.
        let is_current_sim = {
            let state = self.state.read().await;
            state
                .current_sim
                .as_ref()
                .is_some_and(|sim| sim.iccid == iccid)
        };

        if !is_current_sim {
            tracing::debug!(
                "SIM {} is not the currently active SIM, not starting limit monitor",
                iccid
            );
            return;
        }

        let settings = match self.database.get_sim_settings(&iccid) {
            Ok(settings) => settings,
            Err(err) => {
                tracing::error!("Failed to get settings for SIM {}: {}", iccid, err);
                return;
            }
        };

        // data limit disabled -> no limit monitor needed.
        if !settings.data_limit_enabled {
            tracing::info!("Data limit disabled for {}, stopping limit monitor", iccid);
            self.stop_limit_monitor().await;
            return;
        }

        // already monitoring this SIM.
        {
            let current = self.current_iccid.lock().await;
            if current.as_deref() == Some(iccid.as_str()) {
                return;
            }
        }

        // different SIM is being monitored, stop the old monitor first.
        self.stop_limit_monitor().await;

        // remember which SIM are monitoring.
        {
            let mut current = self.current_iccid.lock().await;
            *current = Some(iccid.clone());
        }

        tracing::info!("Starting limit monitor for {}", iccid);

        let limit_tx = self.limit_tx.clone();
        let handle = tokio::spawn(async move {
            let monitor = LimitMonitor::new(iccid.clone(), limit_tx);
            if let Err(err) = monitor.monitor().await {
                tracing::error!("Limit monitor for {} exited: {}", iccid, err);
            }

            // Retry on failure until the backend stops the task.
            // The monitor may fail even while `settings.data_limit_enabled` is still true,
            // without triggering a settings or network state change.
            // Retrying ensures monitoring resumes automatically once the error is resolved.
            loop {
                match monitor.monitor().await {
                    Ok(()) => break,

                    Err(err) => {
                        tracing::warn!("Limit monitor failed for {iccid}: {err}. Retrying...");

                        sleep(Duration::from_secs(5)).await;
                    }
                }
            }
        });

        let mut task = self.limit_task.lock().await;
        *task = Some(handle);
    }

    async fn update_traffic_monitor(&self, iface: String, iccid: Option<String>) {
        let Some(iccid) = iccid else {
            tracing::info!("No active SIM, stopping traffic monitor");
            self.stop_traffic_monitor().await;
            return;
        };

        // don't restart if we're already monitoring the same
        // interface and SIM, and the task is still running.
        {
            let current = self.current_traffic.lock().await;
            let task = self.traffic_task.lock().await;

            let is_running = task.as_ref().is_some_and(|handle| !handle.is_finished());

            if current.as_ref() == Some(&(iface.clone(), iccid.clone())) && is_running {
                return;
            }
        }

        // stop previous monitor.
        self.stop_traffic_monitor().await;

        // remember the interface and SIM being monitored.
        {
            let mut current = self.current_traffic.lock().await;
            *current = Some((iface.clone(), iccid.clone()));
        }

        tracing::info!(
            "Starting traffic monitor for interface {} and SIM {}",
            iface,
            iccid
        );

        let (shutdown_tx, shutdown_rx) = mpsc::channel(1);
        {
            let mut stx = self.traffic_shutdown_tx.lock().await;
            *stx = Some(shutdown_tx);
        }

        let traffic_tx = self.traffic_tx.clone();
        let (retry_stop_tx, mut retry_stop_rx) = watch::channel(false);
        *self.traffic_retry_stop_tx.lock().await = Some(retry_stop_tx);

        let handle = tokio::spawn(async move {
            let mut monitor = TrafficMonitor::new(iface.clone(), iccid, traffic_tx, shutdown_rx);

            // Restart the monitor on failure, as errors may occur even while the interface
            // is still being used for mobile data, without triggering a network state change.
            // Exit on normal shutdown or when the backend requests a stop.
            loop {
                if *retry_stop_rx.borrow() {
                    break;
                }

                match monitor.monitor().await {
                    Ok(()) => break,

                    Err(err) => {
                        tracing::warn!("Traffic monitor failed for {iface}: {err}. Retrying...");

                        tokio::select! {
                            () = sleep(Duration::from_secs(5)) => {}
                            result = retry_stop_rx.changed() => {
                                if result.is_err() || *retry_stop_rx.borrow() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        });

        let mut task = self.traffic_task.lock().await;
        *task = Some(handle);
    }

    async fn sync_nm_state(&self) -> zbus::Result<()> {
        let net_state = self.network_manager.network_state().await?;

        let (networking_changed, wwan_hardware_changed, wwan_changed) = {
            let mut state = self.state.write().await;

            let networking_changed = state.networking_enabled != net_state.networking_enabled;
            let wwan_hardware_changed =
                state.wwan_hardware_enabled != net_state.wwan_hardware_enabled;
            let wwan_changed = state.wwan_enabled != net_state.wwan_enabled;

            state.networking_enabled = net_state.networking_enabled;
            state.wwan_hardware_enabled = net_state.wwan_hardware_enabled;
            state.wwan_enabled = net_state.wwan_enabled;

            (networking_changed, wwan_hardware_changed, wwan_changed)
        };

        let mut changed_properties = Vec::new();
        if networking_changed {
            changed_properties.push(ManagerProperty::NetworkingEnabled);
        }
        if wwan_hardware_changed {
            changed_properties.push(ManagerProperty::WwanHardwareEnabled);
        }
        if wwan_changed {
            changed_properties.push(ManagerProperty::WwanEnabled);
        }
        self.emit_manager_properties_changed(&changed_properties)
            .await?;

        if !net_state.networking_enabled {
            tracing::info!("Overall networking is disabled");
            self.clear_current_connection().await;
            return Ok(());
        }

        if !net_state.wwan_hardware_enabled {
            tracing::info!("Wwan hardware is disabled");
            self.clear_current_connection().await;
            return Ok(());
        }

        if !net_state.wwan_enabled {
            tracing::info!("Mobile broadband devices are currently disabled");
            self.clear_current_connection().await;
            return Ok(());
        }

        if net_state.primary_connection_type != "gsm" {
            tracing::info!(
                primary_connection_type = %net_state.primary_connection_type,
                "Primary connection is not GSM"
            );
            self.clear_current_connection().await;
            return Ok(());
        }

        if net_state.primary_connection.as_str() == "/" {
            tracing::info!("No primary connection");
            self.clear_current_connection().await;
            return Ok(());
        }

        if net_state.ip_interface.is_none() {
            tracing::info!("No primary device interface");
            self.clear_current_connection().await;
            return Ok(());
        }

        tracing::info!(
            "The primary device interface: {}",
            net_state.ip_interface.as_ref().unwrap()
        );

        let current_sim_changed = {
            let mut state = self.state.write().await;

            state.current_interface.clone_from(&net_state.ip_interface);

            let new_current_sim = net_state.current_sim_iccid.as_deref().and_then(|iccid| {
                state
                    .available_sim
                    .iter()
                    .find(|sim| sim.iccid == iccid)
                    .cloned()
            });

            let old_iccid = state.current_sim.as_ref().map(|sim| sim.iccid.as_str());
            let new_iccid = new_current_sim.as_ref().map(|sim| sim.iccid.as_str());
            let changed = old_iccid != new_iccid;

            state.current_sim = new_current_sim;

            changed
        };

        if current_sim_changed {
            self.emit_manager_properties_changed(&[ManagerProperty::CurrentSimIccid])
                .await?;
        }

        let current_iccid = {
            let state = self.state.read().await;
            state.current_sim.as_ref().map(|sim| sim.iccid.clone())
        };

        self.update_traffic_monitor(net_state.ip_interface.unwrap(), current_iccid.clone())
            .await;

        self.update_limit_monitor(current_iccid).await;

        Ok(())
    }

    async fn discover_sim(&self) -> zbus::Result<()> {
        // clear previous sim related state
        {
            let mut state = self.state.write().await;
            state.available_sim.clear();
            state.available_modem.clear();
            state.total_inserted_sim = 0;
            state.total_physical_sim = 0;
            state.total_esim = 0;
            state.total_sim_slots = 0;
        }

        let modems = self.modem_manager.modems().await?;
        let mut all_discovered_modems = Vec::new();
        let mut all_discovered_sims = Vec::new();

        for modem in modems {
            // fetch SIMs associated with this modem
            let sims = self.modem_manager.sims(&modem.path).await?;
            let mut modem_available_sims = Vec::new();

            tracing::info!(
                path = %modem.path,
                manufacturer = %modem.manufacturer,
                imei = %modem.imei,
                total_slots = modem.total_sim_slots,
                inserted_sims = sims.len(),
                "Discovered modem"
            );

            for sim in &sims {
                tracing::info!(
                    modem_path = %modem.path,
                    slot = sim.slot,
                    iccid = %sim.iccid,
                    operator = %sim.operator_name,
                    active = sim.active,
                    "Discovered SIM on modem"
                );

                let sim = Sim::new(
                    sim.iccid.clone(),
                    Some(sim.operator_name.clone()),
                    sim.slot,
                    sim.active,
                    sim.sim_type.clone(),
                    sim.esim_status.clone(),
                    sim.removability.clone(),
                    modem.path.to_string(),
                    self.sim_db_tx.clone(),
                    self.sim_event_tx.clone(),
                );

                // after every sim discovery update database
                self.database.insert_or_update_sim(&sim).map_err(|err| {
                    zbus::Error::Failure(format!(
                        "Failed to insert or update SIM {}: {err}",
                        sim.iccid
                    ))
                })?;
                self.database
                    .insert_sim_settings(&sim.iccid)
                    .map_err(|err| {
                        zbus::Error::Failure(format!(
                            "Failed to insert settings for SIM {}: {err}",
                            sim.iccid
                        ))
                    })?;
                self.database
                    .add_daily_usage(&sim.iccid, 0)
                    .map_err(|err| {
                        zbus::Error::Failure(format!(
                            "Failed to initialize daily usage for SIM {}: {err}",
                            sim.iccid
                        ))
                    })?;

                modem_available_sims.push(sim.clone());
                all_discovered_sims.push(sim);
            }

            all_discovered_modems.push(Modem {
                path: modem.path,
                manufacturer: modem.manufacturer,
                imei: modem.imei,
                total_sim_slots: modem.total_sim_slots,
                total_inserted_sim: u32::try_from(sims.len())
                    .expect("number of inserted SIMs does not fit into u32"),
                primary_sim_slot: modem.primary_sim_slot,
                available_sim: modem_available_sims,
            });
        }

        let new_total_physical_sim = u32::try_from(
            all_discovered_sims
                .iter()
                .filter(|sim| sim.sim_type == "Physical SIM")
                .count(),
        )
        .expect("number of physical SIMs does not fit into u32");
        let new_total_esim = u32::try_from(
            all_discovered_sims
                .iter()
                .filter(|sim| sim.sim_type == "eSIM")
                .count(),
        )
        .expect("number of eSIMs does not fit into u32");

        let (
            total_sim_slots_changed,
            total_inserted_sim_changed,
            total_physical_sim_changed,
            total_esim_changed,
            total_modem_changed,
        ) = {
            let mut state = self.state.write().await;

            let new_total_sim_slots = all_discovered_modems
                .iter()
                .map(|m| m.total_sim_slots)
                .sum();

            let new_total_inserted_sim = all_discovered_modems
                .iter()
                .map(|m| m.total_inserted_sim)
                .sum();

            let new_total_modem = u32::try_from(all_discovered_modems.len())
                .expect("available modem count does not fit in u32");
            let total_sim_slots_changed = state.total_sim_slots != new_total_sim_slots;
            let total_inserted_sim_changed = state.total_inserted_sim != new_total_inserted_sim;
            let total_physical_sim_changed = state.total_physical_sim != new_total_physical_sim;
            let total_esim_changed = state.total_esim != new_total_esim;
            let total_modem_changed =
                u32::try_from(state.available_modem.len()).ok() != Some(new_total_modem);

            state.total_sim_slots = new_total_sim_slots;
            state.total_inserted_sim = new_total_inserted_sim;
            state.total_physical_sim = new_total_physical_sim;
            state.total_esim = new_total_esim;
            state.available_sim = all_discovered_sims;
            state.available_modem = all_discovered_modems;

            tracing::info!(
                total_modems = state.available_modem.len(),
                total_sims = state.available_sim.len(),
                total_slots = state.total_sim_slots,
                "SIM discovery completed successfully"
            );

            (
                total_sim_slots_changed,
                total_inserted_sim_changed,
                total_physical_sim_changed,
                total_esim_changed,
                total_modem_changed,
            )
        };

        let mut changed_properties = Vec::new();
        if total_sim_slots_changed {
            changed_properties.push(ManagerProperty::TotalSimSlots);
        }
        if total_inserted_sim_changed {
            changed_properties.push(ManagerProperty::TotalInsertedSim);
        }
        if total_physical_sim_changed {
            changed_properties.push(ManagerProperty::TotalPhysicalSim);
        }
        if total_esim_changed {
            changed_properties.push(ManagerProperty::TotalEsim);
        }
        if total_modem_changed {
            changed_properties.push(ManagerProperty::TotalModem);
        }
        self.emit_manager_properties_changed(&changed_properties)
            .await?;

        let server = self.session_bus_connection.object_server();
        let iface_ref = server.interface::<_, Manager>(MANAGER_PATH).await?;
        let mut iface = iface_ref.get_mut().await;
        iface.sync_sim_objects().await?;

        Ok(())
    }

    async fn watch_nm(&self) -> zbus::Result<()> {
        let nm = self.network_manager.proxy().await?;

        let mut networking_enabled = nm.receive_networking_enabled_changed().await;
        let mut wwan_enabled = nm.receive_wwan_enabled_changed().await;
        let mut wwan_hardware_enabled = nm.receive_wwan_hardware_enabled_changed().await;
        let mut primary_connection = nm.receive_primary_connection_changed().await;
        let mut primary_connection_type = nm.receive_primary_connection_type_changed().await;

        loop {
            tokio::select! {
                Some(_) = networking_enabled.next() => {
                    tracing::info!("NetworkingEnabled changed");
                }

                Some(_) = wwan_enabled.next() => {
                    tracing::info!("WwanEnabled changed");
                }

                Some(_) = wwan_hardware_enabled.next() => {
                    tracing::info!("WwanHardwareEnabled changed");
                }

                Some(_) = primary_connection.next() => {
                    tracing::info!("PrimaryConnection changed");
                }

                Some(_) = primary_connection_type.next() => {
                    tracing::info!("PrimaryConnectionType changed");
                }

                else => break,
            }

            self.sync_nm_state().await?;
        }

        Ok(())
    }

    async fn watch_mm(&self) -> zbus::Result<()> {
        let events = self.modem_manager.subscribe_events()?;

        while let Ok(event) = events.recv().await {
            match event {
                MmEvent::ModemAdded(path) => {
                    tracing::info!("Modem added: {path}");
                }
                MmEvent::ModemRemoved(path) => {
                    tracing::info!("Modem removed: {path}");
                }
                MmEvent::ModemChanged(path) => {
                    tracing::info!("Modem changed: {path}");
                }
            }
            self.discover_sim().await?;
        }

        Ok(())
    }

    async fn watch_data_limit(&self) -> zbus::Result<()> {
        let mut rx = self.sim_event_tx.subscribe();

        while let Ok(SimEvent::SettingsChanged { iccid }) = rx.recv().await {
            tracing::info!("Settings changed for {}", iccid);
            self.update_limit_monitor(Some(iccid)).await;
        }

        Ok(())
    }

    fn handle_sim_db_request(&self, request: SimDbRequest) {
        match request {
            SimDbRequest::GetTodayUsage { iccid, reply } => {
                let _ = reply.send(
                    self.database
                        .get_today_usage(&iccid)
                        .map_err(|err| err.to_string()),
                );
            }
            SimDbRequest::GetMonthUsage { iccid, reply } => {
                let _ = reply.send(
                    self.database
                        .get_month_usage(&iccid)
                        .map_err(|err| err.to_string()),
                );
            }
            SimDbRequest::GetTotalUsage { iccid, reply } => {
                let _ = reply.send(
                    self.database
                        .get_total_usage(&iccid)
                        .map_err(|err| err.to_string()),
                );
            }
            SimDbRequest::GetUsageInPeriod { iccid, reply } => {
                let result = (|| {
                    let settings = self.database.get_sim_settings(&iccid)?;
                    self.database.get_usage_in_period(
                        &iccid,
                        &settings.usage_period_start_date,
                        &settings.usage_period_end_date,
                    )
                })()
                .map_err(|err| err.to_string());
                let _ = reply.send(result);
            }
            SimDbRequest::GetSettings { iccid, reply } => {
                let _ = reply.send(
                    self.database
                        .get_sim_settings(&iccid)
                        .map_err(|err| err.to_string()),
                );
            }
            SimDbRequest::SetSettings {
                iccid,
                settings,
                reply,
            } => {
                let _ = reply.send(
                    self.database
                        .set_sim_settings(&iccid, &settings)
                        .map_err(|err| err.to_string()),
                );
            }
        }
    }

    async fn watch_sim_db_request(&self) -> zbus::Result<()> {
        let mut rx = self.sim_db_rx.lock().await;

        while let Some(request) = rx.recv().await {
            self.handle_sim_db_request(request);
        }

        Ok(())
    }

    async fn watch_traffic_db_request(&self) -> zbus::Result<()> {
        let mut rx = {
            let mut receiver = self.traffic_rx.lock().await;
            receiver
                .take()
                .expect("traffic watcher can only be started once")
        };

        while let Some(payload) = rx.recv().await {
            tracing::debug!(
                iccid = %payload.iccid,
                usage = payload.usage_bytes,
                "Received traffic update"
            );

            match self
                .database
                .add_daily_usage(&payload.iccid, payload.usage_bytes)
            {
                Ok(()) => {
                    if let Err(err) = self.emit_sim_usage_properties_changed(&payload.iccid).await {
                        tracing::error!(
                            iccid = %payload.iccid,
                            "Failed to emit SIM usage property changed signals: {err}"
                        );
                    }
                }
                Err(err) => {
                    tracing::error!(
                        iccid = %payload.iccid,
                        "Failed to update database with updated usage: {err}"
                    );
                }
            }
        }

        Ok(())
    }

    async fn watch_limit_db_request(&self) -> zbus::Result<()> {
        let mut rx = {
            let mut receiver = self.limit_rx.lock().await;
            receiver
                .take()
                .expect("limit watcher can only be started once")
        };

        while let Some(payload) = rx.recv().await {
            match payload {
                LimitDbRequest::GetStatus { iccid, response_tx } => {
                    let result = self.database.get_sim_settings(&iccid).and_then(|settings| {
                        self.database
                            .get_usage_in_period(
                                &iccid,
                                &settings.usage_period_start_date,
                                &settings.usage_period_end_date,
                            )
                            .map(|usage_bytes| LimitStatus {
                                settings,
                                usage_bytes,
                            })
                    });

                    if response_tx
                        .send(result.map_err(|err| err.to_string()))
                        .is_err()
                    {
                        tracing::debug!(iccid, "Limit monitor stopped before receiving status");
                    }
                }
                LimitDbRequest::ThresholdNotified { iccid } => {
                    self.mark_limit_notification(&iccid, true);
                }
                LimitDbRequest::LimitNotified { iccid } => {
                    self.mark_limit_notification(&iccid, false);
                }
            }
        }

        Ok(())
    }

    fn mark_limit_notification(&self, iccid: &str, threshold: bool) {
        let result = self
            .database
            .get_sim_settings(iccid)
            .and_then(|mut settings| {
                if threshold {
                    settings.threshold_notified = true;
                } else {
                    settings.limit_notified = true;
                }
                self.database.set_sim_settings(iccid, &settings)
            });

        match result {
            Ok(()) if threshold => tracing::debug!(iccid, "Threshold notified set to TRUE"),
            Ok(()) => tracing::debug!(iccid, "Limit notified set to TRUE"),
            Err(err) => tracing::error!(iccid, "Failed to update limit notification state: {err}"),
        }
    }

    async fn watch_devices(&self) -> Result<()> {
        self.discover_sim().await?;
        self.sync_nm_state().await?;
        tokio::try_join!(
            self.watch_nm(),
            self.watch_mm(),
            self.watch_data_limit(),
            self.watch_traffic_db_request(),
            self.watch_limit_db_request()
        )?;
        Ok(())
    }

    pub async fn monitor(&self) -> Result<()> {
        // keep the sim db watcher separate: `discover_sim()` can issue DB requests
        // before `watch_devices()` reaches its inner try_join!(). The DB request watcher must
        // therefore be running during initialization to avoid a deadlock.
        tokio::try_join!(self.watch_devices(), self.watch_sim_db_request())?;
        Ok(())
    }
}
