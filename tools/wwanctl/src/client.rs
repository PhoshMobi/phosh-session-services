/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::collections::HashMap;

use chrono::{Months, NaiveDate};
use clap::ValueEnum;
use phosh_wwan_common::format_bytes;
use zbus::zvariant::OwnedObjectPath;
use zbus::{Connection, Proxy, Result};

const WWAN_SERVICE: &str = "mobi.phosh.Wwan";
const WWAN_PATH: &str = "/mobi/phosh/Wwan";
const WWAN_INTERFACE: &str = "mobi.phosh.Wwan";
const WWAN_SIM_INTERFACE: &str = "mobi.phosh.Wwan.Sim";
const DATE_FORMAT: &str = "%Y-%m-%d";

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

    /// Usage period as YYYY-MM, e.g. 2026-11 for November 2026
    #[value(name = "period")]
    Period,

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
            println!("Period           : {usage_period_start} - {usage_period_end}");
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
            SimProperty::Period => {
                let (start, end) = parse_period(value)?;
                set_period(sim_proxy, start, end).await?;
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
    NaiveDate::parse_from_str(value, DATE_FORMAT)
        .map(|date| date.format(DATE_FORMAT).to_string())
        .map_err(|_| {
            zbus::Error::Failure(format!(
                "Invalid date '{value}': expected format YYYY-MM-DD"
            ))
        })
}

/// Parse a usage period into its first and last day. For now only `YYYY-MM`
fn parse_period(value: &str) -> Result<(NaiveDate, NaiveDate)> {
    // TODO: not a zbus error
    let invalid =
        || zbus::Error::Failure(format!("Invalid period '{value}': expected format YYYY-MM"));

    let (year, month) = value.split_once('-').ok_or_else(invalid)?;
    if year.len() != 4
        || month.len() != 2
        || !(year.bytes().chain(month.bytes())).all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }

    let start = NaiveDate::from_ymd_opt(
        year.parse().map_err(|_| invalid())?,
        month.parse().map_err(|_| invalid())?,
        1,
    )
    .ok_or_else(invalid)?;
    let end = start
        .checked_add_months(Months::new(1))
        .and_then(|next| next.pred_opt())
        .ok_or_else(invalid)?;

    Ok((start, end))
}

/// TODO backend rejects invalid ranges so we need to reject a start
/// date that is later than the end date. We should add a
/// `SetUsagePeriod()` `DBus` method.
fn start_first(new_start: NaiveDate, current_end: NaiveDate) -> bool {
    new_start <= current_end
}

async fn set_period(sim_proxy: &Proxy<'_>, start: NaiveDate, end: NaiveDate) -> Result<()> {
    let current_end: String = sim_proxy.get_property("UsagePeriodEndDate").await?;
    let current_end = NaiveDate::parse_from_str(&current_end, DATE_FORMAT).map_err(|err| {
        zbus::Error::Failure(format!("Invalid stored end date '{current_end}': {err}"))
    })?;

    let start_first = start_first(start, current_end);
    let start = start.format(DATE_FORMAT).to_string();
    let end = end.format(DATE_FORMAT).to_string();

    if start_first {
        sim_proxy
            .set_property("UsagePeriodStartDate", start)
            .await?;
        sim_proxy.set_property("UsagePeriodEndDate", end).await?;
    } else {
        sim_proxy.set_property("UsagePeriodEndDate", end).await?;
        sim_proxy
            .set_property("UsagePeriodStartDate", start)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn period_is_the_whole_month() {
        assert_eq!(
            parse_period("2026-11").unwrap(),
            (date(2026, 11, 1), date(2026, 11, 30))
        );
        // year rollover and leap years
        assert_eq!(
            parse_period("2026-12").unwrap(),
            (date(2026, 12, 1), date(2026, 12, 31))
        );
        assert_eq!(parse_period("2024-02").unwrap().1, date(2024, 2, 29));
        assert_eq!(parse_period("2026-02").unwrap().1, date(2026, 2, 28));
    }

    #[test]
    fn invalid_periods_are_rejected() {
        for value in [
            "",
            "2026",
            "2026-",
            "2026-1",
            "2026-13",
            "2026-00",
            "26-11",
            "20266-11",
            "2026-11-01",
            "2026/11",
            "abcd-ef",
            "+026-11",
            "2026- 1",
        ] {
            assert!(parse_period(value).is_err(), "{value:?} was accepted");
        }
    }

    #[test]
    fn write_order_satisfies_the_service_checks() {
        let (cur_start, cur_end) = (date(2026, 11, 1), date(2026, 11, 30));

        for target in ["2026-12", "2026-11", "2026-10", "2027-03", "2020-01"] {
            let (start, end) = parse_period(target).unwrap();

            // Replay the two checks of the service for the chosen order.
            let (mut s, mut e) = (cur_start, cur_end);
            let order = if start_first(start, cur_end) {
                [true, false]
            } else {
                [false, true]
            };
            for write_start in order {
                if write_start {
                    assert!(start <= e, "{target}: start {start} rejected, end is {e}");
                    s = start;
                } else {
                    assert!(end >= s, "{target}: end {end} rejected, start is {s}");
                    e = end;
                }
            }
            assert_eq!((s, e), (start, end));
        }
    }
}
