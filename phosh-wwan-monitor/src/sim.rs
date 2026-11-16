/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use chrono::NaiveDate;
use tokio::sync::{mpsc, oneshot};
use zbus::interface;

#[derive(Debug, Clone)]
pub enum SimEvent {
    SettingsChanged { iccid: String },
}

#[derive(Debug)]
pub enum SimDbRequest {
    GetTodayUsage {
        iccid: String,
        reply: oneshot::Sender<Result<i64, String>>,
    },
    GetMonthUsage {
        iccid: String,
        reply: oneshot::Sender<Result<i64, String>>,
    },
    GetTotalUsage {
        iccid: String,
        reply: oneshot::Sender<Result<i64, String>>,
    },
    GetUsageInPeriod {
        iccid: String,
        reply: oneshot::Sender<Result<i64, String>>,
    },
    GetSettings {
        iccid: String,
        reply: oneshot::Sender<Result<SimSettings, String>>,
    },
    SetSettings {
        iccid: String,
        settings: SimSettings,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone)]
pub struct SimSettings {
    pub data_limit_enabled: bool,
    pub disable_mobile_data_on_limit: bool,
    pub threshold_notified: bool,
    pub limit_notified: bool,
    pub usage_period_start_date: String,
    pub usage_period_end_date: String,
    pub data_limit_bytes: i64,
    pub usage_alert_threshold_bytes: i64,
}

#[derive(Debug, Clone)]
pub struct Sim {
    pub iccid: String,
    pub operator_name: Option<String>,
    pub slot: u32,
    pub active: bool,
    pub sim_type: String,
    pub esim_status: String,
    pub removability: String,
    pub associated_modem: String,
    db_tx: mpsc::Sender<SimDbRequest>,
    event_tx: tokio::sync::broadcast::Sender<SimEvent>,
}

#[interface(name = "mobi.phosh.Wwan.Sim")]
impl Sim {
    #[zbus(property)]
    fn iccid(&self) -> &str {
        &self.iccid
    }

    #[zbus(property)]
    fn operator_name(&self) -> &str {
        self.operator_name.as_deref().unwrap_or("")
    }

    #[zbus(property)]
    fn slot(&self) -> u32 {
        self.slot
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        self.active
    }

    #[zbus(property)]
    fn sim_type(&self) -> &str {
        &self.sim_type
    }

    #[zbus(property)]
    fn esim_status(&self) -> &str {
        &self.esim_status
    }

    #[zbus(property)]
    fn removability(&self) -> &str {
        &self.removability
    }

    #[zbus(property)]
    fn associated_modem(&self) -> &str {
        &self.associated_modem
    }

    #[zbus(property)]
    async fn today_usage(&self) -> zbus::fdo::Result<i64> {
        let iccid = self.iccid.clone();
        self.db_call(|reply| SimDbRequest::GetTodayUsage { iccid, reply })
            .await
    }

    #[zbus(property)]
    async fn this_month_usage(&self) -> zbus::fdo::Result<i64> {
        let iccid = self.iccid.clone();
        self.db_call(|reply| SimDbRequest::GetMonthUsage { iccid, reply })
            .await
    }

    #[zbus(property)]
    async fn total_usage(&self) -> zbus::fdo::Result<i64> {
        let iccid = self.iccid.clone();
        self.db_call(|reply| SimDbRequest::GetTotalUsage { iccid, reply })
            .await
    }

    #[zbus(property)]
    async fn usage_in_period(&self) -> zbus::fdo::Result<i64> {
        let iccid = self.iccid.clone();
        self.db_call(|reply| SimDbRequest::GetUsageInPeriod { iccid, reply })
            .await
    }

    #[zbus(property)]
    async fn data_limit_enabled(&self) -> zbus::fdo::Result<bool> {
        Ok(self.get_settings().await?.data_limit_enabled)
    }

    #[zbus(property)]
    async fn disable_mobile_data_on_limit(&self) -> zbus::fdo::Result<bool> {
        Ok(self.get_settings().await?.disable_mobile_data_on_limit)
    }

    #[zbus(property)]
    async fn usage_period_start_date(&self) -> zbus::fdo::Result<String> {
        Ok(self.get_settings().await?.usage_period_start_date)
    }

    #[zbus(property)]
    async fn usage_period_end_date(&self) -> zbus::fdo::Result<String> {
        Ok(self.get_settings().await?.usage_period_end_date)
    }

    #[zbus(property)]
    async fn usage_alert_threshold_bytes(&self) -> zbus::fdo::Result<i64> {
        Ok(self.get_settings().await?.usage_alert_threshold_bytes)
    }

    #[zbus(property)]
    async fn data_limit_bytes(&self) -> zbus::fdo::Result<i64> {
        Ok(self.get_settings().await?.data_limit_bytes)
    }

    #[zbus(property)]
    async fn set_data_limit_enabled(&self, enabled: bool) -> zbus::fdo::Result<()> {
        let mut settings = self.get_settings().await?;
        settings.data_limit_enabled = enabled;
        self.set_settings(settings).await
    }

    #[zbus(property)]
    async fn set_disable_mobile_data_on_limit(&self, disabled: bool) -> zbus::fdo::Result<()> {
        let mut settings = self.get_settings().await?;
        settings.disable_mobile_data_on_limit = disabled;
        self.set_settings(settings).await
    }

    #[zbus(property)]
    async fn set_usage_period_start_date(&self, date: String) -> zbus::fdo::Result<()> {
        let new_start = NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|e| {
            zbus::fdo::Error::InvalidArgs(format!("Invalid start date format: {e}"))
        })?;

        let mut settings = self.get_settings().await?;
        if settings.usage_period_start_date == date {
            return Ok(());
        }

        let existing_end =
            NaiveDate::parse_from_str(&settings.usage_period_end_date, "%Y-%m-%d")
                .map_err(|e| zbus::fdo::Error::Failed(format!("Invalid stored end date: {e}")))?;

        if new_start > existing_end {
            return Err(zbus::fdo::Error::InvalidArgs(
                "Start date cannot be after end date".into(),
            ));
        }

        settings.usage_period_start_date = date;
        settings.threshold_notified = false;
        settings.limit_notified = false;
        self.set_settings(settings).await
    }

    #[zbus(property)]
    async fn set_usage_period_end_date(&self, date: String) -> zbus::fdo::Result<()> {
        let new_end = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
            .map_err(|e| zbus::fdo::Error::InvalidArgs(format!("Invalid end date format: {e}")))?;

        let mut settings = self.get_settings().await?;
        if settings.usage_period_end_date == date {
            return Ok(());
        }

        let existing_start =
            NaiveDate::parse_from_str(&settings.usage_period_start_date, "%Y-%m-%d")
                .map_err(|e| zbus::fdo::Error::Failed(format!("Invalid stored start date: {e}")))?;

        if new_end < existing_start {
            return Err(zbus::fdo::Error::InvalidArgs(
                "End date cannot be before start date".into(),
            ));
        }

        settings.usage_period_end_date = date;
        settings.threshold_notified = false;
        settings.limit_notified = false;
        self.set_settings(settings).await
    }

    #[zbus(property)]
    async fn set_data_limit_bytes(&self, bytes: i64) -> zbus::fdo::Result<()> {
        let mut settings = self.get_settings().await?;
        if settings.data_limit_bytes == bytes {
            tracing::debug!("Usage data limit is already set to the requested bytes");
            return Ok(());
        }
        if bytes < 0 || bytes < settings.usage_alert_threshold_bytes {
            return Err(zbus::fdo::Error::InvalidArgs(
                "Requested bytes should not be negative or less than usage threshold bytes".into(),
            ));
        }
        settings.data_limit_bytes = bytes;
        settings.limit_notified = false;
        self.set_settings(settings).await
    }

    #[zbus(property)]
    async fn set_usage_alert_threshold_bytes(&self, bytes: i64) -> zbus::fdo::Result<()> {
        let mut settings = self.get_settings().await?;
        if settings.usage_alert_threshold_bytes == bytes {
            tracing::debug!("Usage alert threshold is already set to the requested bytes");
            return Ok(());
        }
        if bytes < 0 || bytes > settings.data_limit_bytes {
            return Err(zbus::fdo::Error::InvalidArgs(
                "Requested bytes should not be negative or greater than data limit bytes".into(),
            ));
        }
        settings.usage_alert_threshold_bytes = bytes;
        settings.threshold_notified = false;
        self.set_settings(settings).await
    }
}

impl Sim {
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        iccid: String,
        operator_name: Option<String>,
        slot: u32,
        active: bool,
        sim_type: String,
        esim_status: String,
        removability: String,
        associated_modem: String,
        db_tx: mpsc::Sender<SimDbRequest>,
        sim_event_tx: tokio::sync::broadcast::Sender<SimEvent>,
    ) -> Self {
        Sim {
            iccid,
            operator_name,
            slot,
            active,
            sim_type,
            esim_status,
            removability,
            associated_modem,
            db_tx,
            event_tx: sim_event_tx,
        }
    }

    async fn db_call<T, F>(&self, request: F) -> zbus::fdo::Result<T>
    where
        F: FnOnce(oneshot::Sender<Result<T, String>>) -> SimDbRequest,
    {
        let (reply, rx) = oneshot::channel();
        self.db_tx
            .send(request(reply))
            .await
            .map_err(|_| zbus::fdo::Error::Failed("Database worker is not running".into()))?;
        rx.await
            .map_err(|_| zbus::fdo::Error::Failed("Database worker dropped reply".into()))?
            .map_err(zbus::fdo::Error::Failed)
    }

    async fn get_settings(&self) -> zbus::fdo::Result<SimSettings> {
        let iccid = self.iccid.clone();
        self.db_call(|reply| SimDbRequest::GetSettings { iccid, reply })
            .await
    }

    async fn set_settings(&self, settings: SimSettings) -> zbus::fdo::Result<()> {
        let iccid = self.iccid.clone();
        self.db_call(|reply| SimDbRequest::SetSettings {
            iccid,
            settings,
            reply,
        })
        .await?;
        let _ = self.event_tx.send(SimEvent::SettingsChanged {
            iccid: self.iccid.clone(),
        });
        Ok(())
    }
}
