/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::path::PathBuf;

use tokio::sync::mpsc;
use tokio::time::{Duration, interval};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrafficDbRequest {
    pub iccid: String,
    pub usage_bytes: i64,
}

pub struct TrafficMonitor {
    interface: String,
    iccid: String,
    db_tx: mpsc::Sender<TrafficDbRequest>,
    shutdown_rx: mpsc::Receiver<()>,
}

impl TrafficMonitor {
    #[must_use]
    pub fn new(
        interface: String,
        iccid: String,
        db_tx: mpsc::Sender<TrafficDbRequest>,
        shutdown_rx: mpsc::Receiver<()>,
    ) -> Self {
        Self {
            interface,
            iccid,
            db_tx,
            shutdown_rx,
        }
    }

    /// # Errors
    ///
    /// Will return `Err` if the RX/TX statistics cannot be read from sysfs.
    pub async fn monitor(&mut self) -> std::io::Result<()> {
        let mut ticker = interval(Duration::from_secs(1));

        let mut previous_rx = self.read_counter("rx_bytes")?;
        let mut previous_tx = self.read_counter("tx_bytes")?;
        let mut accumulated_bytes: i64 = 0;
        let mut elapsed_seconds: u8 = 0;

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let current_rx = self.read_counter("rx_bytes")?;
                    let current_tx = self.read_counter("tx_bytes")?;
                    let delta_rx = current_rx.saturating_sub(previous_rx);
                    let delta_tx = current_tx.saturating_sub(previous_tx);
                    previous_rx = current_rx;
                    previous_tx = current_tx;

                    let total_delta = (delta_rx + delta_tx).cast_signed();
                    accumulated_bytes += total_delta;
                    elapsed_seconds += 1;

                    tracing::debug!(
                        "{}: +{} Bytes down, +{} Bytes up, accumulated {} Bytes ({}/10s)",
                        self.interface,
                        delta_rx,
                        delta_tx,
                        accumulated_bytes,
                        elapsed_seconds
                    );

                    if elapsed_seconds >= 10 {
                        self.flush(&mut accumulated_bytes).await;
                        elapsed_seconds = 0;
                    }
                }
                // flush the accumulated bytes, if traffic monitor stopped before 10 second.
                _ = self.shutdown_rx.recv() => {
                    tracing::info!("Shutdown signal received for {}, flushing remaining data", self.interface);
                    self.flush(&mut accumulated_bytes).await;
                    break;
                }
            }
        }

        Ok(())
    }

    async fn flush(&self, accumulated_bytes: &mut i64) {
        if *accumulated_bytes <= 0 {
            return;
        }

        let update = TrafficDbRequest {
            iccid: self.iccid.clone(),
            usage_bytes: *accumulated_bytes,
        };

        if let Err(err) = self.db_tx.send(update).await {
            tracing::error!("Failed to send traffic database request: {err}");
        } else {
            tracing::info!(
                "Flushed {} bytes for interface {}",
                *accumulated_bytes,
                self.interface
            );

            *accumulated_bytes = 0;
        }
    }

    fn read_counter(&self, counter: &str) -> std::io::Result<u64> {
        let path: PathBuf = ["/sys/class/net", &self.interface, "statistics", counter]
            .iter()
            .collect();

        let contents = std::fs::read_to_string(path)?;

        Ok(contents.trim().parse().unwrap_or(0))
    }
}
