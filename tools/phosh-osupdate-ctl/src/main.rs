/*
 * Copyright 2026 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::collections::HashMap;
use std::fmt::Write;

use clap::{Parser, Subcommand};
use zbus::names::BusName;
use zbus::{Connection, OwnedVariant, Result, proxy};

const SERVICE: &str = "mobi.phosh.OsUpdater";

/// `CheckForUpdates` flag: Check even if the connection is metered
const IGNORE_METERED: u32 = 1 << 0;

#[proxy(
    interface = "mobi.phosh.OsUpdater",
    default_service = "mobi.phosh.OsUpdater",
    default_path = "/mobi/phosh/OsUpdater"
)]
trait OsUpdater {
    #[zbus(property)]
    fn update_available(&self) -> Result<bool>;

    #[zbus(property)]
    fn update_version(&self) -> Result<String>;

    fn list_features(&self) -> Result<HashMap<String, HashMap<String, OwnedVariant>>>;

    fn check_for_updates(&self, flags: u32) -> Result<()>;
}

#[derive(Parser, Debug)]
#[command(
    name = "phosh-osupdate-ctl",
    version,
    about = "Query the phosh OS updater",
    long_about = "phosh-osupdate-ctl is a command-line tool for querying phosh-os-updater \
                 for pending host updates, the optional features of the host and to \
                 check for updates."
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Show whether the last update check found a new version
    Status,

    /// List the optional features of the host
    Features,

    /// Check for updates now
    Check {
        /// Check even if the connection is metered
        #[arg(long)]
        ignore_metered: bool,
    },
}

/// A feature as shown to the user
#[derive(Debug, PartialEq, Eq)]
struct Feature {
    id: String,
    description: String,
    documentation: Vec<String>,
    enabled: bool,
}

impl Feature {
    fn from_dbus(id: String, mut props: HashMap<String, OwnedVariant>) -> Result<Self> {
        let mut take = |key: &str| {
            props
                .remove(key)
                .ok_or_else(|| zbus::Error::Failure(format!("Feature '{id}' has no {key}")))
        };
        let description = String::try_from(take("Description")?)?;
        let documentation = Vec::<String>::try_from(take("Documentation")?)?;
        let enabled = bool::try_from(take("Enabled")?)?;

        Ok(Self {
            id,
            description,
            documentation,
            enabled,
        })
    }
}

fn format_status(update_version: Option<&str>) -> String {
    match update_version {
        Some(version) => format!("Update available: {version}\n"),
        None => "No update available\n".to_owned(),
    }
}

fn format_features(features: &[Feature]) -> String {
    if features.is_empty() {
        return "No features available.\n".to_owned();
    }

    let mut out = String::new();
    for f in features {
        let state = if f.enabled { "enabled" } else { "disabled" };
        let _ = writeln!(out, "{} ({state})", f.id);
        if !f.description.is_empty() {
            let _ = writeln!(out, "  {}", f.description);
        }
        for url in &f.documentation {
            let _ = writeln!(out, "  {url}");
        }
    }
    out
}

async fn print_status(proxy: &OsUpdaterProxy<'_>) -> Result<()> {
    let version = if proxy.update_available().await? {
        Some(proxy.update_version().await?)
    } else {
        None
    };
    print!("{}", format_status(version.as_deref()));
    Ok(())
}

async fn check_service_running(connection: &Connection) -> Result<()> {
    let dbus_proxy = zbus::fdo::DBusProxy::new(connection).await?;
    let bus_name = BusName::try_from(SERVICE)?;

    if !dbus_proxy.name_has_owner(bus_name).await? {
        return Err(zbus::Error::Failure(format!(
            "{SERVICE} service is not running. \
            Please make sure phosh-os-updater is running."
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
    let proxy = OsUpdaterProxy::new(&connection).await?;

    match args.command {
        Command::Status => print_status(&proxy).await?,
        Command::Features => {
            let mut features = proxy
                .list_features()
                .await?
                .into_iter()
                .map(|(id, props)| Feature::from_dbus(id, props))
                .collect::<Result<Vec<_>>>()?;
            features.sort_by(|a, b| a.id.cmp(&b.id));
            print!("{}", format_features(&features));
        }
        Command::Check { ignore_metered } => {
            let flags = if ignore_metered { IGNORE_METERED } else { 0 };
            proxy.check_for_updates(flags).await?;
            print_status(&proxy).await?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use zbus::Variant;

    use super::*;

    fn props(description: &str, docs: &[&str], enabled: bool) -> HashMap<String, OwnedVariant> {
        let docs: Vec<String> = docs.iter().map(|d| (*d).to_owned()).collect();
        HashMap::from([
            (
                "Description".to_owned(),
                OwnedVariant::try_from(Variant::from(description.to_owned())).unwrap(),
            ),
            (
                "Documentation".to_owned(),
                OwnedVariant::try_from(Variant::from(docs)).unwrap(),
            ),
            (
                "Enabled".to_owned(),
                OwnedVariant::try_from(Variant::from(enabled)).unwrap(),
            ),
        ])
    }

    #[test]
    fn feature_from_dbus() {
        let f = Feature::from_dbus(
            "devel".to_owned(),
            props("Development tools", &["https://example.com/devel"], false),
        )
        .unwrap();
        assert_eq!(
            f,
            Feature {
                id: "devel".to_owned(),
                description: "Development tools".to_owned(),
                documentation: vec!["https://example.com/devel".to_owned()],
                enabled: false,
            }
        );
    }

    #[test]
    fn feature_with_missing_key_is_error() {
        let mut p = props("", &[], true);
        p.remove("Documentation");
        assert!(Feature::from_dbus("broken".to_owned(), p).is_err());
    }

    #[test]
    fn status_is_formatted() {
        assert_eq!(format_status(Some("2")), "Update available: 2\n");
        assert_eq!(format_status(None), "No update available\n");
    }

    #[test]
    fn features_are_formatted() {
        let features = [
            Feature::from_dbus("waydroid".to_owned(), props("", &[], true)).unwrap(),
            Feature::from_dbus(
                "devel".to_owned(),
                props("Development tools", &["https://example.com/devel"], false),
            )
            .unwrap(),
        ];
        assert_eq!(
            format_features(&features),
            "waydroid (enabled)\n\
             devel (disabled)\n  Development tools\n  https://example.com/devel\n"
        );
        assert_eq!(format_features(&[]), "No features available.\n");
    }
}
