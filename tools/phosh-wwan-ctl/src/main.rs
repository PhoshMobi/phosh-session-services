/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Gotam Gorabh <gautamy672@gmail.com>
 */

mod client;

use clap::{Parser, Subcommand};
use client::{SimProperty, WwanClient};
use zbus::names::BusName;
use zbus::{Connection, Result};

const WWAN_SERVICE: &str = "mobi.phosh.Wwan";

#[derive(Parser, Debug)]
#[command(
    name = "phosh-wwan-ctl",
    version,
    about = "Monitor and configure mobile data usage",
    long_about = "phosh-wwan-ctl is a command-line tool for inspecting mobile data usage \
                 and configuring per-SIM usage limits, alerts, and usage periods."
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Show the current WWAN status
    Status,

    /// List available SIM cards
    List {
        #[command(subcommand)]
        resource: ListResource,
    },

    /// Show detailed SIM information
    Info {
        #[command(subcommand)]
        resource: InfoResource,
    },

    /// Show SIM data usage
    Usage {
        #[command(subcommand)]
        resource: UsageResource,
    },

    /// Show SIM data usage settings
    Settings {
        #[command(subcommand)]
        resource: SettingsResource,
    },

    /// Configure SIM data usage settings
    Set {
        #[command(subcommand)]
        resource: SetResource,
    },
}

#[derive(Subcommand, Debug)]
enum ListResource {
    Sim,
}

#[derive(Subcommand, Debug)]
enum InfoResource {
    Sim { iccid: String },
}

#[derive(Subcommand, Debug)]
enum UsageResource {
    Sim { iccid: String },
}

#[derive(Subcommand, Debug)]
enum SettingsResource {
    Sim { iccid: String },
}

#[derive(Subcommand, Debug)]
enum SetResource {
    Sim {
        iccid: String,
        #[arg(value_enum)]
        property: SimProperty,
        value: String,
    },
}

async fn check_service_running(connection: &Connection) -> Result<()> {
    let dbus_proxy = zbus::fdo::DBusProxy::new(connection).await?;
    let bus_name = BusName::try_from(WWAN_SERVICE)?;

    if !dbus_proxy.name_has_owner(bus_name).await? {
        return Err(zbus::Error::Failure(format!(
            "{WWAN_SERVICE} service is not running. \
            Please make sure the WWAN service is running."
        )));
    }

    Ok(())
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let args = Args::parse();
    let connection = Connection::session().await?;

    check_service_running(&connection).await?;
    let client = WwanClient::init(&connection).await?;

    match args.command {
        Command::Status => client.status().await?,
        Command::List { resource } => match resource {
            ListResource::Sim => client.list_sim().await?,
        },
        Command::Info { resource } => match resource {
            InfoResource::Sim { iccid } => client.sim_info(&iccid).await?,
        },
        Command::Usage { resource } => match resource {
            UsageResource::Sim { iccid } => client.sim_usage(&iccid).await?,
        },
        Command::Settings { resource } => match resource {
            SettingsResource::Sim { iccid } => client.sim_settings(&iccid).await?,
        },
        Command::Set { resource } => match resource {
            SetResource::Sim {
                iccid,
                property,
                value,
            } => {
                client.set_sim_property(&iccid, property, &value).await?;
            }
        },
    }

    Ok(())
}
