// SPDX-FileCopyrightText: 2026 Phosh.mobi e.V.
// SPDX-License-Identifier: GPL-3.0-or-later

use futures_lite::stream::StreamExt;
use log::{debug, trace, warn};
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, Result};

use crate::proxies::{
    ActiveConnectionProxy, DeviceProxy, ModemProxy, NetworkManagerProxy, SimProxy,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connectivity {
    Unknown,
    None,
    Portal,
    Limited,
    Full,
}

impl TryFrom<u32> for Connectivity {
    type Error = u32;

    fn try_from(value: u32) -> std::result::Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Unknown),
            1 => Ok(Self::None),
            2 => Ok(Self::Portal),
            3 => Ok(Self::Limited),
            4 => Ok(Self::Full),
            other => Err(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metered {
    Unknown = 0,
    Yes = 1,
    No = 2,
    GuessYes = 3,
    GuessNo = 4,
}

impl TryFrom<u32> for Metered {
    type Error = u32;

    fn try_from(value: u32) -> std::result::Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Unknown),
            1 => Ok(Self::Yes),
            2 => Ok(Self::No),
            3 => Ok(Self::GuessYes),
            4 => Ok(Self::GuessNo),
            value => Err(value),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NmState {
    pub networking_enabled: bool,
    pub wwan_hardware_enabled: bool,
    pub wwan_enabled: bool,
    pub primary_connection_type: String,
    pub primary_connection: OwnedObjectPath,
    pub ip_interface: Option<String>,
    pub current_sim_iccid: Option<String>,
}

#[derive(Clone)]
pub struct NetworkManager {
    conn: Connection,
}

impl NetworkManager {
    /// # Errors
    ///
    /// Will return `Err` if the connection to the `DBus` system bus fails
    pub async fn new() -> Result<Self> {
        Ok(Self {
            conn: Connection::system().await?,
        })
    }

    /// # Errors
    ///
    /// Will return `Err` if the `NetworkManager` D-Bus proxy cannot be created.
    pub async fn proxy(&self) -> Result<NetworkManagerProxy<'_>> {
        NetworkManagerProxy::new(&self.conn).await
    }

    /// # Errors
    ///
    /// Will return `Err` if the `NetworkManager` properties cannot be queried
    pub async fn network_state(&self) -> Result<NmState> {
        let proxy = NetworkManagerProxy::new(&self.conn).await?;

        let networking_enabled = proxy.networking_enabled().await?;
        let wwan_hardware_enabled = proxy.wwan_hardware_enabled().await?;
        let wwan_enabled = proxy.wwan_enabled().await?;
        let primary_connection_type = proxy.primary_connection_type().await?;
        let primary_connection = proxy.primary_connection().await?;

        let (ip_interface, current_sim_iccid) =
            self.active_interface_and_sim(&primary_connection).await;

        Ok(NmState {
            networking_enabled,
            wwan_hardware_enabled,
            wwan_enabled,
            primary_connection_type,
            primary_connection,
            ip_interface,
            current_sim_iccid,
        })
    }

    async fn active_interface_and_sim(
        &self,
        primary_path: &OwnedObjectPath,
    ) -> (Option<String>, Option<String>) {
        if primary_path.as_str().is_empty() || primary_path.as_str() == "/" {
            return (None, None);
        }
        let Ok(builder) = ActiveConnectionProxy::builder(&self.conn).path(primary_path) else {
            return (None, None);
        };
        let Ok(active) = builder.build().await else {
            return (None, None);
        };
        let Ok(devices) = active.devices().await else {
            return (None, None);
        };
        let Some(device_path) = devices.first() else {
            return (None, None);
        };
        let Ok(builder) = DeviceProxy::builder(&self.conn).path(device_path) else {
            return (None, None);
        };
        let Ok(device) = builder.build().await else {
            return (None, None);
        };

        let iface = device.ip_interface().await.ok();
        let iccid = self.fetch_sim_iccid(&device).await.ok();

        (iface, iccid)
    }

    async fn fetch_sim_iccid(&self, device: &DeviceProxy<'_>) -> zbus::Result<String> {
        let modem_path = device.udi().await?;
        if modem_path == "/" || modem_path.is_empty() {
            return Err(zbus::Error::Failure("No modem UDI".into()));
        }

        let modem = ModemProxy::builder(&self.conn)
            .path(modem_path.as_str())?
            .build()
            .await?;

        let sim_path = modem.sim().await?;
        if sim_path.as_str() == "/" || sim_path.as_str().is_empty() {
            return Err(zbus::Error::Failure("No SIM path".into()));
        }

        let sim = SimProxy::builder(&self.conn)
            .path(sim_path.as_str())?
            .build()
            .await?;

        sim.sim_identifier().await
    }

    /// # Errors
    ///
    /// Will return `Err` if the `DBus` calls fail
    pub async fn monitor_connectivity<F>(&self, mut callback: F) -> Result<()>
    where
        F: FnMut(Connectivity, Metered) + Send + 'static,
    {
        let nm = NetworkManagerProxy::new(&self.conn).await?;

        let props = zbus::fdo::PropertiesProxy::builder(&self.conn)
            .destination("org.freedesktop.NetworkManager")?
            .path(nm.inner().path())?
            .build()
            .await?;

        // Initial sync
        let initial = nm.connectivity().await?;
        let mut connectivity = match Connectivity::try_from(initial) {
            Ok(c) => c,
            Err(v) => {
                debug!("Unknown connectivity value {v}");
                Connectivity::Unknown
            }
        };

        let initial = nm.metered().await?;
        let mut metered = match Metered::try_from(initial) {
            Ok(m) => m,
            Err(v) => {
                debug!("Unknown metered value {v}");
                Metered::Unknown
            }
        };
        trace!("Initial metered: {metered:?}");
        callback(connectivity, metered);

        // Listen for property changes
        let mut props_changed = props.receive_properties_changed().await?;
        while let Some(signal) = props_changed.next().await {
            let args = signal.args()?;
            let mut notify = false;

            if args.interface_name() != "org.freedesktop.NetworkManager" {
                continue;
            }

            if let Some(value) = args.changed_properties().get("Connectivity") {
                let val: u32 = value.downcast_ref()?;
                match Connectivity::try_from(val) {
                    Ok(new_connectivity) => {
                        if connectivity != new_connectivity {
                            debug!("Connectivity changed: {new_connectivity:?}");
                            connectivity = new_connectivity;
                            notify = true;
                        }
                    }
                    Err(v) => {
                        warn!("Unknown connectivity value {v}");
                    }
                }
            }

            if let Some(value) = args.changed_properties().get("Metered") {
                let val: u32 = value.downcast_ref()?;
                match Metered::try_from(val) {
                    Ok(new_metered) => {
                        if metered != new_metered {
                            debug!("Metered changed: {new_metered:?}");
                            metered = new_metered;
                            notify = true;
                        }
                    }
                    Err(v) => {
                        warn!("Unknown metered value {v}");
                    }
                }
            }

            if notify {
                callback(connectivity, metered);
            }
        }

        Ok(())
    }
}
