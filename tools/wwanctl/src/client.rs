/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::collections::HashMap;

use chrono::NaiveDate;
use clap::ValueEnum;
use phosh_wwan_common::format_bytes;
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, Proxy, Result};

const WWAN_SERVICE: &str = "mobi.phosh.Wwan";
const WWAN_PATH: &str = "/mobi/phosh/Wwan";
const WWAN_INTERFACE: &str = "mobi.phosh.Wwan";
const WWAN_SIM_INTERFACE: &str = "mobi.phosh.Wwan.Sim";

#[derive(ValueEnum, Debug, Clone)]
pub enum SimProperty {
    #[value(name = "data-limit-enabled")]
    DataLimitEnabled,

    #[value(name = "data-limit-bytes")]
    DataLimitBytes,

    #[value(name = "alert-threshold-bytes")]
    AlertThresholdBytes,

    #[value(name = "disable-mobile-data-on-limit")]
    DisableDataOnLimit,

    #[value(name = "period-start-date")]
    PeriodStartDate,

    #[value(name = "period-end-date")]
    PeriodEndDate,
}

pub struct WwanClient<'a> {
    wwan_proxy: Proxy<'a>,
    sim_proxies: HashMap<OwnedObjectPath, Proxy<'a>>,
}

impl<'a> WwanClient<'a> {
    pub async fn init(connection: &'a Connection) -> Result<Self> {
        let wwan_proxy = Proxy::new(connection, WWAN_SERVICE, WWAN_PATH, WWAN_INTERFACE).await?;

        let object_manager = zbus::fdo::ObjectManagerProxy::builder(connection)
            .destination(WWAN_SERVICE)?
            .path(WWAN_PATH)?
            .build()
            .await?;

        let objects = object_manager.get_managed_objects().await?;
        let mut sim_proxies = HashMap::new();

        for (path, interfaces) in objects {
            if interfaces.contains_key(WWAN_SIM_INTERFACE) {
                let sim_proxy =
                    Proxy::new(connection, WWAN_SERVICE, path.clone(), WWAN_SIM_INTERFACE).await?;
                sim_proxies.insert(path, sim_proxy);
            }
        }

        Ok(Self {
            wwan_proxy,
            sim_proxies,
        })
    }

    pub async fn status(&self) -> Result<()> {
        let networking_enabled: bool = self.wwan_proxy.get_property("NetworkingEnabled").await?;
        let wwan_hardware_enabled: bool =
            self.wwan_proxy.get_property("WwanHardwareEnabled").await?;
        let wwan_enabled: bool = self.wwan_proxy.get_property("WwanEnabled").await?;

        let total_sim_slots: u32 = self.wwan_proxy.get_property("TotalSimSlots").await?;
        let total_inserted_sim: u32 = self.wwan_proxy.get_property("TotalInsertedSim").await?;
        let total_physical_sim: u32 = self.wwan_proxy.get_property("TotalPhysicalSim").await?;
        let total_esim: u32 = self.wwan_proxy.get_property("TotalEsim").await?;
        let total_modem: u32 = self.wwan_proxy.get_property("TotalModem").await?;
        let current_sim_iccid: String = self.wwan_proxy.get_property("CurrentSimIccid").await?;

        println!("WWAN Status");
        println!("-----------");
        println!(
            "Networking Enabled:        {}",
            if networking_enabled { "Yes" } else { "No" }
        );
        println!(
            "WWAN Hardware Enabled:     {}",
            if wwan_hardware_enabled { "Yes" } else { "No" }
        );
        println!(
            "Mobile Data Enabled:       {}",
            if wwan_enabled { "Yes" } else { "No" }
        );
        println!();
        println!("Modems:            {total_modem}");
        if total_modem == 0 {
            println!("No Modem Found");
            return Ok(());
        }
        println!("Total SIM slots:   {total_sim_slots}");
        println!("Total SIM inserted:{total_inserted_sim}");
        println!("   Physical SIMs:   {total_physical_sim}");
        println!("   eSIMs:           {total_esim}");

        if current_sim_iccid.is_empty() {
            println!("Current monitored SIM for mobile data:       none (Wi-Fi is primary)");
        } else {
            println!("Current monitored SIM for mobile data:       {current_sim_iccid}");
        }

        Ok(())
    }

    pub async fn list_sim(&self) -> Result<()> {
        println!("Available SIMs:");
        println!("---------------");

        if self.sim_proxies.is_empty() {
            println!("No SIMs available.");
            return Ok(());
        }

        for sim_proxy in self.sim_proxies.values() {
            let iccid: String = sim_proxy.get_property("Iccid").await?;
            println!("  {iccid}");
        }

        Ok(())
    }

    pub async fn sim_info(&self, requested_iccid: &str) -> Result<()> {
        for sim_proxy in self.sim_proxies.values() {
            let iccid: String = sim_proxy.get_property("Iccid").await?;
            if iccid != requested_iccid {
                continue;
            }

            let slot: u32 = sim_proxy.get_property("Slot").await?;
            let active: bool = sim_proxy.get_property("Active").await?;
            let sim_type: String = sim_proxy.get_property("SimType").await?;
            let esim_status: String = sim_proxy.get_property("EsimStatus").await?;
            let removability: String = sim_proxy.get_property("Removability").await?;
            let associated_modem: String = sim_proxy.get_property("AssociatedModem").await?;

            println!("SIM Information");
            println!("----------------");
            println!("ICCID            : {iccid}");
            println!("Slot             : {slot}");
            println!("Active           : {active}");
            println!("SIM Type         : {sim_type}");
            println!("eSIM Status      : {esim_status}");
            println!("Removability     : {removability}");
            println!("Associated Modem : {associated_modem}");

            return Ok(());
        }

        Err(zbus::Error::Failure(format!(
            "SIM with ICCID '{requested_iccid}' not found. \
            Use 'wwanctl list sim' to see available SIMs."
        )))
    }

    pub async fn sim_usage(&self, requested_iccid: &str) -> Result<()> {
        for sim_proxy in self.sim_proxies.values() {
            let iccid: String = sim_proxy.get_property("Iccid").await?;
            if iccid != requested_iccid {
                continue;
            }

            let today_usage: i64 = sim_proxy.get_property("TodayUsage").await?;
            let this_month_usage: i64 = sim_proxy.get_property("ThisMonthUsage").await?;
            let total_usage: i64 = sim_proxy.get_property("TotalUsage").await?;
            let usage_in_period: i64 = sim_proxy.get_property("UsageInPeriod").await?;
            let usage_period_start: String = sim_proxy.get_property("UsagePeriodStartDate").await?;
            let usage_period_end: String = sim_proxy.get_property("UsagePeriodEndDate").await?;

            println!("SIM Usage");
            println!("---------");
            println!("SIM              : {iccid}");
            println!("Today            : {}", format_bytes(today_usage));
            println!("This month       : {}", format_bytes(this_month_usage));
            println!("Total            : {}", format_bytes(total_usage));
            println!(
                "Period           : {} - {}",
                usage_period_start, usage_period_end
            );
            println!("Period usage     : {}", format_bytes(usage_in_period));

            return Ok(());
        }

        Err(zbus::Error::Failure(format!(
            "SIM with ICCID '{requested_iccid}' not found."
        )))
    }

    pub async fn sim_settings(&self, requested_iccid: &str) -> Result<()> {
        for sim_proxy in self.sim_proxies.values() {
            let iccid: String = sim_proxy.get_property("Iccid").await?;
            if iccid != requested_iccid {
                continue;
            }

            let data_limit_enabled: bool = sim_proxy.get_property("DataLimitEnabled").await?;
            let data_limit: i64 = sim_proxy.get_property("DataLimitBytes").await?;
            let alert_threshold: i64 = sim_proxy.get_property("UsageAlertThresholdBytes").await?;
            let disable_mobile_data: bool =
                sim_proxy.get_property("DisableMobileDataOnLimit").await?;
            let period_start: String = sim_proxy.get_property("UsagePeriodStartDate").await?;
            let period_end: String = sim_proxy.get_property("UsagePeriodEndDate").await?;

            println!("SIM Settings");
            println!("------------");
            println!("SIM              : {iccid}");
            println!(
                "Data limit       : {}",
                if data_limit_enabled {
                    "enabled"
                } else {
                    "disabled"
                }
            );
            println!("Data limit usage : {}", format_bytes(data_limit));
            println!("Alert threshold  : {}", format_bytes(alert_threshold));
            println!(
                "Disable on limit : {}",
                if disable_mobile_data { "Yes" } else { "No" }
            );
            println!("Period start  Date    : {period_start}");
            println!("Period end Date       : {period_end}");

            return Ok(());
        }

        Err(zbus::Error::Failure(format!(
            "SIM with ICCID '{requested_iccid}' not found."
        )))
    }

    pub async fn set_sim_property(
        &self,
        iccid: &str,
        property: SimProperty,
        value: &str,
    ) -> Result<()> {
        let sim_proxy = self.get_sim_by_iccid(iccid).await?;

        match property {
            SimProperty::DataLimitEnabled => {
                let val: bool = value
                    .parse()
                    .map_err(|_| zbus::Error::Failure("Expected bool".into()))?;
                sim_proxy.set_property("DataLimitEnabled", val).await?;
            }
            SimProperty::DataLimitBytes => {
                let val: i64 = value
                    .parse()
                    .map_err(|_| zbus::Error::Failure("Expected i64".into()))?;
                sim_proxy.set_property("DataLimitBytes", val).await?;
            }
            SimProperty::AlertThresholdBytes => {
                let val: i64 = value
                    .parse()
                    .map_err(|_| zbus::Error::Failure("Expected i64".into()))?;
                sim_proxy
                    .set_property("UsageAlertThresholdBytes", val)
                    .await?;
            }
            SimProperty::DisableDataOnLimit => {
                let val: bool = value
                    .parse()
                    .map_err(|_| zbus::Error::Failure("Expected bool".into()))?;
                sim_proxy
                    .set_property("DisableMobileDataOnLimit", val)
                    .await?;
            }
            SimProperty::PeriodStartDate => {
                let date = validate_date(value)?;
                sim_proxy.set_property("UsagePeriodStartDate", date).await?;
            }
            SimProperty::PeriodEndDate => {
                let date = validate_date(value)?;
                sim_proxy.set_property("UsagePeriodEndDate", date).await?;
            }
        }

        Ok(())
    }

    async fn get_sim_by_iccid(&self, requested_iccid: &str) -> Result<&Proxy<'a>> {
        for sim_proxy in self.sim_proxies.values() {
            let iccid: String = sim_proxy.get_property("Iccid").await?;
            if iccid == requested_iccid {
                return Ok(sim_proxy);
            }
        }
        Err(zbus::Error::Failure(format!(
            "SIM with ICCID '{requested_iccid}' not found."
        )))
    }
}

fn validate_date(value: &str) -> Result<String> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map(|date| date.format("%Y-%m-%d").to_string())
        .map_err(|_| {
            zbus::Error::Failure(format!(
                "Invalid date '{}': expected format YYYY-MM-DD",
                value
            ))
        })
}
