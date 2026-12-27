// SPDX-FileCopyrightText: 2026 Phosh.mobi e.V.
// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt;

#[derive(Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub description: String,
}

/// A feature of the host (e.g. `BengalOS` dev or waydroid sysexts)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feature {
    pub id: String,
    pub description: String,
    /// URLs of the documentation
    pub documentation: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug)]
pub enum UpdateError {
    Failed(String),
    NotSupported(String),
    Timeout(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(msg) | Self::Timeout(msg) => write!(f, "{msg}"),
            Self::NotSupported(service) => write!(f, "Service {service} not supported "),
        }
    }
}
impl std::error::Error for UpdateError {}
