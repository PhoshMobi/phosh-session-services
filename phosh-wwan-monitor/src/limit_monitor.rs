/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use gettextrs::gettext;
use phosh_session_services::{nm, noti, pms};
use phosh_wwan_common::format_bytes;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Duration, interval};

use crate::SimSettings;

const APP_ID: &str = "mobi.phosh.Wwan";
const MOBILE_SETTINGS_PANEL: &str = "cellular";

#[derive(Debug)]
pub struct LimitStatus {
    pub settings: SimSettings,
    pub usage_bytes: i64,
}

#[derive(Debug)]
pub enum LimitDbRequest {
    GetStatus {
        iccid: String,
        response_tx: oneshot::Sender<Result<LimitStatus, String>>,
    },
    ThresholdNotified {
        iccid: String,
    },
    LimitNotified {
        iccid: String,
    },
}

pub struct LimitMonitor {
    iccid: String,
    db_tx: mpsc::Sender<LimitDbRequest>,
}

#[allow(clippy::missing_errors_doc, clippy::missing_panics_doc)]
impl LimitMonitor {
    #[must_use]
    pub fn new(iccid: String, db_tx: mpsc::Sender<LimitDbRequest>) -> Self {
        Self { iccid, db_tx }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn monitor(&self) -> zbus::Result<()> {
        tracing::info!("Started limit monitor for {}", self.iccid);

        let network_manager = nm::NetworkManager::new().await?;
        let nm_proxy = network_manager.proxy().await?;

        let mut noti_manager = noti::NotiManager::new(APP_ID).await.map_err(|err| {
            zbus::Error::Failure(format!("Failed to create notification manager: {err}"))
        })?;

        let notification_listener = noti_manager.clone();

        // Ensure the notification listener is cancelled when the monitor exits.
        let mut notification_tasks = JoinSet::new();

        notification_tasks.spawn(async move {
            let result = notification_listener
                .monitor(|event| match event {
                    noti::Event::ActionInvoked { id, action } => {
                        tracing::info!("Notification action invoked: id={}, action={}", id, action);

                        if action == "open" {
                            tokio::spawn(async {
                                match pms::MobileSettingsPanel::new().await {
                                    Ok(panel) => {
                                        if let Err(err) =
                                            panel.open_panel(MOBILE_SETTINGS_PANEL, None).await
                                        {
                                            tracing::error!(
                                                "Failed to open Mobile Settings panel: {}",
                                                err
                                            );
                                        }
                                    }

                                    Err(err) => {
                                        tracing::error!(
                                            "Failed to create MobileSettingsPanel: {}",
                                            err
                                        );
                                    }
                                }
                            });
                        }
                    }
                })
                .await;

            if let Err(err) = result {
                tracing::error!("Notification action monitor failed: {}", err);
            }
        });

        let mut ticker = interval(Duration::from_secs(10));
        loop {
            ticker.tick().await;

            let status = self.get_status().await?;
            let setting = status.settings;
            let usage = status.usage_bytes;

            if usage >= setting.usage_alert_threshold_bytes && !setting.threshold_notified {
                tracing::info!(
                    "Data usage threshold reached for {}: {} / {}",
                    self.iccid,
                    format_bytes(usage),
                    format_bytes(setting.usage_alert_threshold_bytes)
                );

                let notification = noti::Noti::new()
                    .icon("network-cellular-signal-excellent-symbolic")
                    .summary(gettext("Mobile data usage threshold reached"))
                    .body(
                        gettext("{usage} of {limit} used")
                            .replace("{usage}", &format_bytes(usage))
                            .replace(
                                "{limit}",
                                &format_bytes(setting.usage_alert_threshold_bytes),
                            ),
                    )
                    .actions(vec!["open".to_string(), gettext("Open")]);

                match noti_manager.notify(notification, Some(5000), None).await {
                    Ok(_) => {
                        tracing::debug!("Threshold notification sent for {}", self.iccid);

                        self.db_tx
                            .send(LimitDbRequest::ThresholdNotified {
                                iccid: self.iccid.clone(),
                            })
                            .await
                            .map_err(|_| {
                                zbus::Error::Failure("Limit update channel closed".to_string())
                            })?;
                        tracing::debug!("Threshold notified set to TRUE for {}", self.iccid);
                    }

                    Err(err) => {
                        tracing::error!("Failed to send threshold notification: {}", err);
                    }
                }
            }

            if usage >= setting.data_limit_bytes {
                if setting.disable_mobile_data_on_limit {
                    tracing::info!("Disabling mobile data for {}", self.iccid);

                    if let Err(err) = nm_proxy.set_wwan_enabled(false).await {
                        tracing::error!("Failed to disable mobile data: {err}");
                    }
                }

                if !setting.limit_notified {
                    tracing::info!(
                        "Data usage limit reached for {}: {} / {}",
                        self.iccid,
                        format_bytes(usage),
                        format_bytes(setting.data_limit_bytes)
                    );

                    let notification = noti::Noti::new()
                        .icon("network-cellular-signal-excellent-symbolic")
                        .summary(gettext("Mobile data limit reached"))
                        .body(
                            gettext("{usage} of {limit} used")
                                .replace("{usage}", &format_bytes(usage))
                                .replace("{limit}", &format_bytes(setting.data_limit_bytes)),
                        )
                        .actions(vec!["open".to_string(), gettext("Open")]);

                    match noti_manager.notify(notification, Some(5000), None).await {
                        Ok(_) => {
                            tracing::debug!("Data limit notification sent for {}", self.iccid);

                            self.db_tx
                                .send(LimitDbRequest::LimitNotified {
                                    iccid: self.iccid.clone(),
                                })
                                .await
                                .map_err(|_| {
                                    zbus::Error::Failure("Limit update channel closed".to_string())
                                })?;

                            tracing::debug!("Limit notified set to TRUE for {}", self.iccid);
                        }

                        Err(err) => {
                            tracing::error!("Failed to send data-limit notification: {}", err);
                        }
                    }
                }
            }
        }
    }

    async fn get_status(&self) -> zbus::Result<LimitStatus> {
        let (response_tx, response_rx) = oneshot::channel();
        self.db_tx
            .send(LimitDbRequest::GetStatus {
                iccid: self.iccid.clone(),
                response_tx,
            })
            .await
            .map_err(|_| zbus::Error::Failure("Limit update channel closed".to_string()))?;

        response_rx
            .await
            .map_err(|_| zbus::Error::Failure("Limit status response dropped".to_string()))?
            .map_err(zbus::Error::Failure)
    }
}
