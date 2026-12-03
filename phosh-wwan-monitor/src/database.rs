/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::{env, fs};

use chrono::{Datelike, Duration, Local, NaiveDate};
use rusqlite::{Connection, Result};

use crate::{Sim, SimSettings};

const MIB: i64 = 1024 * 1024;
const GIB: i64 = 1024 * MIB;
const DEFAULT_DATA_LIMIT_BYTES: i64 = 2 * GIB;
const DEFAULT_USAGE_ALERT_THRESHOLD_BYTES: i64 = 1536 * MIB;
const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("migrations/001_initial.sql")),
    // add next migration here
];

#[derive(Debug, Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    db_path: PathBuf,
}

#[allow(clippy::missing_errors_doc, clippy::missing_panics_doc)]
impl Database {
    pub fn init() -> Result<Self> {
        let db_path = Self::generate_db_path();
        let conn = Connection::open(&db_path)?;
        let db = Database {
            conn: Arc::new(Mutex::new(conn)),
            db_path: db_path.clone(),
        };

        db.migrate()?;
        Ok(db)
    }

    fn generate_db_path() -> PathBuf {
        let data_dir = env::var_os("XDG_DATA_HOME")
            .map_or_else(
                || {
                    let home = env::var_os("HOME").expect("HOME environment variable is not set");
                    PathBuf::from(home).join(".local/share")
                },
                PathBuf::from,
            )
            .join("phosh-wwan-monitor");

        fs::create_dir_all(&data_dir).expect("Failed to create data directory");

        data_dir.join("wwan.db")
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        let current_version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let latest_version = MIGRATIONS.last().map_or(0, |(version, _)| *version);

        if current_version > latest_version {
            return Err(rusqlite::Error::InvalidQuery);
        }

        for &(version, sql) in MIGRATIONS {
            if version <= current_version {
                continue;
            }
            tracing::info!("Applying database migration {}", version);

            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }

        Ok(())
    }

    #[must_use]
    pub fn get_db_path(&self) -> PathBuf {
        self.db_path.clone()
    }

    pub fn insert_sim_settings(&self, iccid: &str) -> Result<()> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        // Default period
        let start_date = current_month_start();
        let end_date = current_month_end();

        conn.execute(
            "
            INSERT OR IGNORE INTO sim_settings (
                iccid,
                data_limit_enabled,
                disable_mobile_data_on_limit,
                threshold_notified,
                limit_notified,
                usage_period_start_date,
                usage_period_end_date,
                data_limit_bytes,
                usage_alert_threshold_bytes
            )
            VALUES (?1, 0, 0, 0, 0, ?2, ?3, ?4, ?5)
            ",
            rusqlite::params![
                iccid,
                start_date,
                end_date,
                DEFAULT_DATA_LIMIT_BYTES,
                DEFAULT_USAGE_ALERT_THRESHOLD_BYTES,
            ],
        )?;

        Ok(())
    }

    pub fn get_sim_settings(&self, iccid: &str) -> Result<SimSettings> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        conn.query_row(
            "
            SELECT
                data_limit_enabled,
                disable_mobile_data_on_limit,
                threshold_notified,
                limit_notified,
                usage_period_start_date,
                usage_period_end_date,
                data_limit_bytes,
                usage_alert_threshold_bytes
            FROM sim_settings
            WHERE iccid = ?1
            ",
            [iccid],
            |row| {
                Ok(SimSettings {
                    data_limit_enabled: row.get(0)?,
                    disable_mobile_data_on_limit: row.get(1)?,
                    threshold_notified: row.get(2)?,
                    limit_notified: row.get(3)?,
                    usage_period_start_date: row.get(4)?,
                    usage_period_end_date: row.get(5)?,
                    data_limit_bytes: row.get(6)?,
                    usage_alert_threshold_bytes: row.get(7)?,
                })
            },
        )
    }

    pub fn set_sim_settings(&self, iccid: &str, settings: &SimSettings) -> Result<()> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        conn.execute(
            "
            UPDATE sim_settings
            SET
                data_limit_enabled = ?2,
                disable_mobile_data_on_limit = ?3,
                threshold_notified = ?4,
                limit_notified = ?5,
                usage_period_start_date = ?6,
                usage_period_end_date = ?7,
                data_limit_bytes = ?8,
                usage_alert_threshold_bytes = ?9
            WHERE iccid = ?1
            ",
            (
                iccid,
                settings.data_limit_enabled,
                settings.disable_mobile_data_on_limit,
                settings.threshold_notified,
                settings.limit_notified,
                &settings.usage_period_start_date,
                &settings.usage_period_end_date,
                settings.data_limit_bytes,
                settings.usage_alert_threshold_bytes,
            ),
        )?;

        Ok(())
    }

    pub fn set_threshold_notified(&self, iccid: &str) -> Result<()> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");
        conn.execute(
            "UPDATE sim_settings SET threshold_notified = 1 WHERE iccid = ?1",
            [iccid],
        )?;
        Ok(())
    }

    /// Reaching the limit implies reaching threshold, so this marks both as notified.
    pub fn set_limit_notified(&self, iccid: &str) -> Result<()> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");
        conn.execute(
            "UPDATE sim_settings SET threshold_notified = 1, limit_notified = 1 WHERE iccid = ?1",
            [iccid],
        )?;
        Ok(())
    }

    pub fn insert_or_update_sim(&self, sim: &Sim) -> Result<()> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        conn.execute(
            "
            INSERT INTO sim (iccid, operator_name, slot, active)
            VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(iccid) DO UPDATE SET
                operator_name = excluded.operator_name,
                slot = excluded.slot,
                active = excluded.active
            ",
            (
                &sim.iccid,
                sim.operator_name.as_deref(),
                sim.slot,
                sim.active,
            ),
        )?;

        Ok(())
    }

    pub fn add_daily_usage(&self, iccid: &str, bytes: i64) -> Result<()> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        let today = Local::now().date_naive().to_string();

        conn.execute(
            "
            INSERT INTO daily_usage (iccid, date, usage)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(iccid, date) DO UPDATE SET
                usage = usage + excluded.usage
            ",
            (iccid, today, bytes),
        )?;

        Ok(())
    }

    pub fn get_today_usage(&self, iccid: &str) -> Result<i64> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        let today = Local::now().date_naive().to_string();

        conn.query_row(
            "
            SELECT COALESCE(SUM(usage), 0)
            FROM daily_usage
            WHERE iccid = ?1
              AND date = ?2
            ",
            (iccid, today),
            |row| row.get(0),
        )
    }

    pub fn get_month_usage(&self, iccid: &str) -> Result<i64> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        let now = chrono::Local::now();
        let year = now.format("%Y").to_string();
        let month = now.format("%m").to_string();

        conn.query_row(
            "
            SELECT COALESCE(SUM(usage), 0)
            FROM daily_usage
            WHERE iccid = ?1
              AND strftime('%Y', date) = ?2
              AND strftime('%m', date) = ?3
            ",
            (iccid, year.as_str(), month.as_str()),
            |row| row.get(0),
        )
    }

    pub fn get_total_usage(&self, iccid: &str) -> Result<i64> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        conn.query_row(
            "
            SELECT COALESCE(SUM(usage), 0)
            FROM daily_usage
            WHERE iccid = ?1
            ",
            [iccid],
            |row| row.get(0),
        )
    }

    pub fn get_usage_in_period(
        &self,
        iccid: &str,
        start_date: &str,
        end_date: &str,
    ) -> Result<i64> {
        let conn = self.conn.lock().expect("Failed to acquire database lock");

        conn.query_row(
            "
            SELECT COALESCE(SUM(usage), 0)
            FROM daily_usage
            WHERE iccid = ?1
              AND date >= ?2
              AND date <= ?3
            ",
            (iccid, start_date, end_date),
            |row| row.get(0),
        )
    }
}

fn current_month_start() -> String {
    let today = Local::now().date_naive();

    NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
        .expect("Invalid first day of current month")
        .format("%Y-%m-%d")
        .to_string()
}

fn current_month_end() -> String {
    let today = Local::now().date_naive();

    // First day of next month
    let next_month = if today.month() == 12 {
        NaiveDate::from_ymd_opt(today.year() + 1, 1, 1).expect("Invalid first day of January")
    } else {
        NaiveDate::from_ymd_opt(today.year(), today.month() + 1, 1)
            .expect("Invalid first day of next month")
    };

    // One day before next month
    (next_month - Duration::days(1))
        .format("%Y-%m-%d")
        .to_string()
}
