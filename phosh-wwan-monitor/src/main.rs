/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

use std::process::ExitCode;
use std::sync::Arc;

use gettextrs::{bind_textdomain_codeset, bindtextdomain, setlocale, textdomain};
use phosh_wwan_monitor::{Backend, Database, Manager, State, config};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::RwLock;

fn i18n_init() {
    unsafe {
        setlocale(gettextrs::LocaleCategory::LcAll, "");
    }
    bindtextdomain(config::GETTEXT_PACKAGE, config::LOCALEDIR)
        .expect("Unable to bind the text domain");
    bind_textdomain_codeset(config::GETTEXT_PACKAGE, "UTF-8")
        .expect("Unable to set the text domain encoding");
    textdomain(config::GETTEXT_PACKAGE).expect("Unable to switch to the text domain");
}

async fn shutdown_signal() {
    let mut term = signal(SignalKind::terminate()).expect("Unable to install SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt::init();

    i18n_init();

    let database = match Database::init() {
        Ok(db) => db,
        Err(error) => {
            tracing::error!("Failed to initialize database: {error}");
            return ExitCode::FAILURE;
        }
    };
    let binding = database.get_db_path();
    let path = binding.display();
    tracing::info!("The database path: {path}");

    let state = Arc::new(RwLock::new(State::default()));
    let manager = match Manager::new(Arc::clone(&state)).await {
        Ok(manager) => manager,
        Err(error) => {
            tracing::error!("Failed to create manager: {error}");
            return ExitCode::FAILURE;
        }
    };

    let session_con = manager.connection();

    if let Err(error) = manager.serve().await {
        tracing::error!("Failed to serve manager: {error}");
        return ExitCode::FAILURE;
    }

    tracing::info!("Wwan monitor is running!");

    let database = Arc::new(database);
    let backend = match Backend::new(Arc::clone(&state), database, session_con).await {
        Ok(backend) => backend,
        Err(error) => {
            tracing::error!("Failed to initialize backend: {error}");
            return ExitCode::FAILURE;
        }
    };

    tokio::select! {
        result = backend.monitor() => {
            if let Err(error) = result {
                tracing::error!("Backend monitor failed: {error}");
                return ExitCode::FAILURE;
            }
        }
        () = shutdown_signal() => {
            tracing::info!("Shutting down");
            backend.shutdown().await;
        }
    }

    ExitCode::SUCCESS
}
