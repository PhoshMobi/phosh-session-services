/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::collections::HashSet;
use std::sync::Arc;

use tokio::sync::RwLock;
use zbus::connection::Connection;
use zbus::fdo::RequestNameFlags;
use zbus::interface;

use crate::{Sim, State};

const BUS_NAME: &str = "mobi.phosh.Wwan";
const MANAGER_PATH: &str = "/mobi/phosh/Wwan";
const SIM_PATH_PREFIX: &str = "/mobi/phosh/Wwan/Sim";

pub struct Manager {
    cnx: Connection,
    state: Arc<RwLock<State>>,
    exported_sims: HashSet<String>,
}

#[interface(name = "mobi.phosh.Wwan")]
#[allow(clippy::missing_errors_doc)]
impl Manager {
    #[zbus(property)]
    async fn networking_enabled(&self) -> bool {
        let state = self.state.read().await;
        state.networking_enabled
    }

    #[zbus(property)]
    async fn wwan_hardware_enabled(&self) -> bool {
        let state = self.state.read().await;
        state.wwan_hardware_enabled
    }

    #[zbus(property)]
    async fn wwan_enabled(&self) -> bool {
        let state = self.state.read().await;
        state.wwan_enabled
    }

    #[zbus(property)]
    async fn total_sim_slots(&self) -> u32 {
        let state = self.state.read().await;
        state.total_sim_slots
    }

    #[zbus(property)]
    async fn total_inserted_sim(&self) -> u32 {
        let state = self.state.read().await;
        state.total_inserted_sim
    }

    #[zbus(property)]
    async fn total_physical_sim(&self) -> u32 {
        let state = self.state.read().await;
        state.total_physical_sim
    }

    #[zbus(property)]
    async fn total_esim(&self) -> u32 {
        let state = self.state.read().await;
        state.total_esim
    }

    #[zbus(property)]
    async fn total_modem(&self) -> u32 {
        let state = self.state.read().await;
        u32::try_from(state.available_modem.len())
            .expect("available modem count does not fit in u32")
    }

    #[zbus(property)]
    async fn current_sim_iccid(&self) -> String {
        let state = self.state.read().await;
        state
            .current_sim
            .as_ref()
            .map(|sim| sim.iccid.clone())
            .unwrap_or_default()
    }
}

#[allow(clippy::missing_errors_doc)]
impl Manager {
    pub async fn new(state: Arc<RwLock<State>>) -> zbus::Result<Self> {
        let cnx = Connection::session().await?;
        Ok(Self {
            cnx,
            state,
            exported_sims: HashSet::new(),
        })
    }

    pub fn connection(&self) -> Connection {
        self.cnx.clone()
    }

    pub async fn sync_sim_objects(&mut self) -> zbus::Result<()> {
        let server = self.cnx.object_server();
        let state = self.state.read().await;

        let sims = state.available_sim.clone();

        let old_paths: Vec<_> = self.exported_sims.drain().collect();

        for path in old_paths {
            tracing::info!("Removing exported SIM object at {}", path);
            server.remove::<Sim, _>(path.as_str()).await?;
            self.exported_sims.remove(&path);
        }

        for sim in sims {
            let path = sim_object_path(&sim.iccid);
            tracing::info!("Serving SIM object at {}", path);
            server.at(path.clone(), sim.clone()).await?;
            self.exported_sims.insert(path);
        }

        Ok(())
    }

    pub async fn serve(self) -> zbus::Result<()> {
        let cnx = self.cnx.clone();
        let server = cnx.object_server();

        tracing::info!("Serving manager: {MANAGER_PATH}");
        server.at(MANAGER_PATH, self).await?;

        tracing::info!("Serving ObjectManager: {MANAGER_PATH}");
        server.at(MANAGER_PATH, zbus::fdo::ObjectManager {}).await?;

        tracing::info!("Requesting bus name: {BUS_NAME}");
        // Fail if we can't acquire the bus name
        cnx.request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
            .await?;

        tracing::info!("WWAN service is ready.");

        Ok(())
    }
}

pub(crate) fn sim_object_path(iccid: &str) -> String {
    format!("{SIM_PATH_PREFIX}/{iccid}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim_object_path_uses_iccid_as_path_component() {
        assert_eq!(
            sim_object_path("8991101200003204512"),
            format!("{SIM_PATH_PREFIX}/8991101200003204512")
        );
    }

    #[tokio::test]
    #[ignore = "needs a session bus: dbus-run-session -- cargo test -- --ignored"]
    async fn second_instance_does_not_start() {
        let state = Arc::new(RwLock::new(State::default()));

        let first = Manager::new(Arc::clone(&state)).await.unwrap();
        first.serve().await.unwrap();

        let second = Manager::new(state).await.unwrap();
        let result = second.serve().await;
        assert!(
            matches!(result, Err(zbus::Error::NameTaken)),
            "a second instance must fail to take the name, got {result:?}"
        );
    }
}
