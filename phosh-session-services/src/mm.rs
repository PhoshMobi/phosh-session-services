/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::collections::HashMap;

use futures_lite::{Stream, StreamExt, stream};
use log::info;
use zbus::fdo::ManagedObjects;
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{Connection, MatchRule, MessageStream, Result};

use crate::proxies::{ModemProxy, ObjectManagerProxy, SimProxy};

const MM_SERVICE: &str = "org.freedesktop.ModemManager1";
const MODEM_INTERFACE: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_PATH_NAMESPACE: &str = "/org/freedesktop/ModemManager1/Modem";
/// Properties of the modem interface that make us look at the SIMs again.
const WATCHED_PROPERTIES: [&str; 3] = ["Sim", "SimSlots", "PrimarySimSlot"];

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

    /// Use an existing connection instead of the system bus, e.g. for tests.
    #[must_use]
    pub fn from_connection(conx: Connection) -> Self {
        Self { conx }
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

    /// Stream of modem related events.
    ///
    /// # Errors
    ///
    /// Will return `Err` if the signal subscriptions cannot be set up
    pub async fn events(&self) -> Result<impl Stream<Item = MmEvent> + Unpin + use<>> {
        let object_manager = ObjectManagerProxy::new(&self.conx).await?;

        let added = object_manager
            .receive_interfaces_added()
            .await?
            .filter_map(|signal| {
                let args = signal.args().ok()?;
                if !args.interfaces_and_properties.contains_key(MODEM_INTERFACE) {
                    return None;
                }
                info!("Modem added at path: {}", args.object_path);
                Some(MmEvent::ModemAdded(args.object_path))
            });

        let removed = object_manager
            .receive_interfaces_removed()
            .await?
            .filter_map(|signal| {
                let args = signal.args().ok()?;
                if !args.interfaces.iter().any(|i| i == MODEM_INTERFACE) {
                    return None;
                }
                info!("Modem removed at path: {}", args.object_path);
                Some(MmEvent::ModemRemoved(args.object_path))
            });

        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(MM_SERVICE)?
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .path_namespace(MODEM_PATH_NAMESPACE)?
            .build();
        let changed = MessageStream::for_match_rule(rule, &self.conx, None)
            .await?
            .filter_map(|msg| {
                let msg = msg.ok()?;
                let path = OwnedObjectPath::from(msg.header().path()?.to_owned());
                let (interface, changed, invalidated): (
                    String,
                    HashMap<String, OwnedValue>,
                    Vec<String>,
                ) = msg.body().deserialize().ok()?;

                if interface != MODEM_INTERFACE
                    || !WATCHED_PROPERTIES.iter().any(|name| {
                        changed.contains_key(*name) || invalidated.iter().any(|i| i == name)
                    })
                {
                    return None;
                }
                info!("SIM properties changed on modem {path}");
                Some(MmEvent::ModemChanged(path))
            });

        Ok(stream::race(stream::race(added, removed), changed))
    }
}
