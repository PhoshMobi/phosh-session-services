/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use futures_lite::StreamExt;
use log::{error, info};
use zbus::fdo::ManagedObjects;
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, Result};

use crate::proxies::{ModemProxy, ObjectManagerProxy, SimProxy};

const MODEM_INTERFACE: &str = "org.freedesktop.ModemManager1.Modem";

#[derive(Debug, Clone)]
pub struct ModemInfo {
    pub path: OwnedObjectPath,
    pub manufacturer: String,
    pub imei: String,
    pub total_sim_slots: u32,
    pub primary_sim_slot: u32,
}

#[derive(Debug, Clone)]
pub struct SimInfo {
    pub path: OwnedObjectPath,
    pub slot: u32,
    pub iccid: String,
    pub imsi: String,
    pub operator_identifier: String,
    pub operator_name: String,
    pub active: bool,
    pub sim_type: String,
    pub esim_status: String,
    pub removability: String,
}

#[derive(Debug, Clone)]
pub enum MmEvent {
    ModemAdded(OwnedObjectPath),
    ModemRemoved(OwnedObjectPath),
    ModemChanged(OwnedObjectPath),
}

pub struct ModemManager {
    conx: Connection,
}

impl ModemManager {
    /// # Errors
    ///
    /// Will return `Err` if the connection to the `DBus` system bus fails
    pub async fn new() -> Result<Self> {
        Ok(Self {
            conx: Connection::system().await?,
        })
    }

    async fn managed_objects(&self) -> Result<ManagedObjects> {
        let proxy = ObjectManagerProxy::new(&self.conx).await?;
        proxy.get_managed_objects().await
    }

    /// # Errors
    ///
    /// Will return `Err` if the modem objects cannot be queried from `ModemManager`
    pub async fn modems(&self) -> Result<Vec<ModemInfo>> {
        let managed_objects = self.managed_objects().await?;
        let mut modems = Vec::new();

        for (path, interfaces) in managed_objects {
            if !interfaces.contains_key(MODEM_INTERFACE) {
                continue;
            }

            let modem = self.modem(&path).await?;
            modems.push(modem);
        }

        Ok(modems)
    }

    async fn modem(&self, path: &OwnedObjectPath) -> Result<ModemInfo> {
        let proxy = ModemProxy::builder(&self.conx)
            .path(path.clone())?
            .build()
            .await?;

        let manufacturer = proxy.manufacturer().await?;
        let imei = proxy.equipment_identifier().await?;
        let sim_slots = proxy.sim_slots().await?;
        let primary_sim_slot = proxy.primary_sim_slot().await?;

        Ok(ModemInfo {
            path: path.clone(),
            manufacturer,
            imei,
            total_sim_slots: sim_slots
                .len()
                .try_into()
                .expect("number of SIM slots does not fit into u32"),
            primary_sim_slot,
        })
    }

    /// # Errors
    ///
    /// Will return `Err` if the modem or any SIM property cannot be read
    pub async fn sims(&self, modem_path: &OwnedObjectPath) -> Result<Vec<SimInfo>> {
        let modem = ModemProxy::builder(&self.conx)
            .path(modem_path.clone())?
            .build()
            .await?;

        let slots = modem.sim_slots().await?;
        let mut sims = Vec::new();

        for (index, slot) in slots.into_iter().enumerate() {
            if slot.as_str() == "/" {
                continue;
            }

            let slot_number =
                u32::try_from(index + 1).map_err(|e| zbus::Error::Failure(e.to_string()))?;

            let sim = SimProxy::builder(&self.conx)
                .path(slot.clone())?
                .build()
                .await?;

            // See https://www.freedesktop.org/software/ModemManager/api/latest/ModemManager-Flags-and-Enumerations.html#MMSimType
            let sim_type = match sim.sim_type().await? {
                1 => "Physical SIM",
                2 => "eSIM",
                _ => "Unknown",
            };

            // See https://www.freedesktop.org/software/ModemManager/api/latest/ModemManager-Flags-and-Enumerations.html#MMSimEsimStatus
            let esim_status = match sim.esim_status().await? {
                1 => "No Profiles",
                2 => "With Profiles",
                _ => "Unknown",
            };

            // See https://www.freedesktop.org/software/ModemManager/api/latest/ModemManager-Flags-and-Enumerations.html#MMSimRemovability
            let removability = match sim.removability().await? {
                1 => "Removable",
                2 => "Not Removable",
                _ => "Unknown",
            };

            sims.push(SimInfo {
                path: slot,
                slot: slot_number,
                iccid: sim.sim_identifier().await?,
                imsi: sim.imsi().await?,
                operator_identifier: sim.operator_identifier().await?,
                operator_name: sim.operator_name().await?,
                active: sim.active().await?,
                sim_type: sim_type.to_string(),
                esim_status: esim_status.to_string(),
                removability: removability.to_string(),
            });
        }

        Ok(sims)
    }

    /// # Errors
    ///
    /// Will return `Err` if the event stream cannot be initialized
    pub fn subscribe_events(&self) -> Result<async_channel::Receiver<MmEvent>> {
        let (tx, rx) = async_channel::bounded(32);
        let conx = self.conx.clone();

        tokio::spawn(async move {
            if let Err(e) = Self::run_event_loop(conx, tx).await {
                error!("ModemManager event stream loop failed: {e:?}");
            }
        });

        Ok(rx)
    }

    async fn run_event_loop(conx: Connection, tx: async_channel::Sender<MmEvent>) -> Result<()> {
        let object_manager = ObjectManagerProxy::new(&conx).await?;

        let mut added_stream = object_manager.receive_interfaces_added().await?;
        let mut removed_stream = object_manager.receive_interfaces_removed().await?;

        // Watch pre-existing modems
        let initial_objects = object_manager.get_managed_objects().await?;
        for (path, interfaces) in initial_objects {
            if interfaces.contains_key(MODEM_INTERFACE) {
                Self::spawn_modem_watcher(&conx, path, tx.clone()).await?;
            }
        }

        loop {
            tokio::select! {
                Some(signal) = added_stream.next() => {
                    if let Ok(args) = signal.args() {
                        let path = args.object_path;
                        let interfaces = args.interfaces_and_properties;

                        if interfaces.contains_key(MODEM_INTERFACE) {
                            info!("Modem added at path: {path}");
                            let _ = Self::spawn_modem_watcher(&conx, path.clone(), tx.clone()).await;
                            let _ = tx.send(MmEvent::ModemAdded(path)).await;
                        }
                    }
                }

                Some(signal) = removed_stream.next() => {
                    if let Ok(args) = signal.args() {
                        let path = args.object_path;
                        let interfaces = args.interfaces;

                        if interfaces.iter().any(|i| i == MODEM_INTERFACE) {
                            info!("Modem removed at path: {path}");
                            let _ = tx.send(MmEvent::ModemRemoved(path)).await;
                        }
                    }
                }
            }
        }
    }

    async fn spawn_modem_watcher(
        conx: &Connection,
        path: OwnedObjectPath,
        tx: async_channel::Sender<MmEvent>,
    ) -> Result<()> {
        let proxy = ModemProxy::builder(conx)
            .path(path.clone())?
            .build()
            .await?;

        let mut sim_stream = proxy.receive_sim_changed().await;
        let mut slots_stream = proxy.receive_sim_slots_changed().await;
        let mut primary_stream = proxy.receive_primary_sim_slot_changed().await;

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(_) = sim_stream.next() => {
                        info!("Active SIM changed on modem {path}");
                        if tx.send(MmEvent::ModemChanged(path.clone())).await.is_err() {
                            break;
                        }
                    }
                    Some(_) = slots_stream.next() => {
                        info!("SIM slots changed on modem {path}");
                        if tx.send(MmEvent::ModemChanged(path.clone())).await.is_err() {
                            break;
                        }
                    }
                    Some(_) = primary_stream.next() => {
                        info!("Primary SIM slot changed on modem {path}");
                        if tx.send(MmEvent::ModemChanged(path.clone())).await.is_err() {
                            break;
                        }
                    }
                    else => break,
                }
            }
        });

        Ok(())
    }
}
