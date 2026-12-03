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
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};
use zbus::{Connection, Result};

use crate::sampler::Sampler;
use crate::{Database, Manager, Modem, Sim, SimDbRequest, SimEvent, State};

const MANAGER_PATH: &str = "/mobi/phosh/Wwan";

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

    sampler: Mutex<Option<Sampler>>,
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
            sampler: Mutex::new(None),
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

        self.stop_sampler().await;
    }

    async fn update_sampler(&self, interface: String, iccid: Option<String>) {
        let Some(iccid) = iccid else {
            tracing::info!("No active SIM, stopping sampler");
            self.stop_sampler().await;
            return;
        };

        let mut slot = self.sampler.lock().await;
        if slot
            .as_ref()
            .is_some_and(|sampler| sampler.is_running_for(&interface, &iccid))
        {
            return;
        }
        if let Some(old) = slot.take() {
            old.stop().await;
        }

        tracing::info!("Starting sampler for {interface} and SIM {iccid}");
        *slot = Some(Sampler::start(
            interface,
            iccid,
            Arc::clone(&self.database),
            self.session_bus_connection.clone(),
            self.network_manager.clone(),
        ));
    }

    async fn stop_sampler(&self) {
        let sampler = self.sampler.lock().await.take();
        if let Some(sampler) = sampler {
            sampler.stop().await;
        }
    }

    /// Writes out what we sampled so far
    pub async fn shutdown(&self) {
        self.stop_sampler().await;
    }

    async fn watch_settings(&self) -> zbus::Result<()> {
        let mut rx = self.sim_event_tx.subscribe();

        loop {
            let iccid = match rx.recv().await {
                Ok(SimEvent::SettingsChanged { iccid }) => Some(iccid),
                Err(RecvError::Lagged(skipped)) => {
                    tracing::warn!("Missed {skipped} settings events");
                    None
                }
                Err(RecvError::Closed) => return Ok(()),
            };

            if let Some(sampler) = self.sampler.lock().await.as_ref()
                && iccid
                    .as_deref()
                    .is_none_or(|iccid| iccid == sampler.iccid())
            {
                sampler.poke();
            }
        }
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

        self.update_sampler(net_state.ip_interface.unwrap(), current_iccid)
            .await;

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
        let mut events = self.modem_manager.events().await?;

        while let Some(event) = events.next().await {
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

    async fn watch_devices(&self) -> Result<()> {
        self.discover_sim().await?;
        self.sync_nm_state().await?;
        tokio::try_join!(self.watch_nm(), self.watch_mm(), self.watch_settings())?;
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
