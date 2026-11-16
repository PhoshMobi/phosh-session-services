/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use zbus::zvariant::OwnedObjectPath;

use crate::Sim;

#[derive(Debug, Default)]
pub struct Modem {
    pub path: OwnedObjectPath,
    pub manufacturer: String,
    pub imei: String,
    pub total_sim_slots: u32,
    pub total_inserted_sim: u32,
    pub primary_sim_slot: u32,
    pub available_sim: Vec<Sim>,
}

#[derive(Debug, Default)]
pub struct State {
    pub networking_enabled: bool,
    pub wwan_hardware_enabled: bool,
    pub wwan_enabled: bool,
    pub current_interface: Option<String>,
    pub available_modem: Vec<Modem>,
    pub total_sim_slots: u32,
    pub total_inserted_sim: u32,
    pub total_physical_sim: u32,
    pub total_esim: u32,
    pub available_sim: Vec<Sim>,
    // current_sim: SIM that is currently used for GSM connection else None
    pub current_sim: Option<Sim>,
}
