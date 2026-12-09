// SPDX-FileCopyrightText: 2026 Phosh.mobi e.V.
// SPDX-License-Identifier: GPL-3.0-or-later

//! Update check via the `io.systemd.SysUpdate` Varlink interface.

use std::path::PathBuf;
use std::time::Duration;

use log::{debug, trace};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use zlink::tokio::unix;
use zlink::{ReplyError, proxy, varlink_service};

use crate::updater::{UpdateError, UpdateInfo};

const SYSUPDATE_INTERFACE: &str = "io.systemd.SysUpdate";
const SYSUPDATE_ADDRESS: &str = "/run/systemd/io.systemd.SysUpdate";

// `CheckNew` checks on the remote site so give that some time:
const CHECK_TIMEOUT: Duration = Duration::from_mins(1);

impl From<zlink::Error> for UpdateError {
    fn from(err: zlink::Error) -> Self {
        Self::Failed(format!("sysupdate Varlink error: {err}"))
    }
}

#[derive(Debug, Serialize)]
struct HostTarget {
    class: &'static str,
}

#[derive(Debug, Deserialize)]
struct CheckNewReply {
    available: String,
}

#[derive(Debug, Deserialize)]
struct TargetId {
    class: String,
}

#[derive(Debug, Deserialize)]
struct Target {
    id: TargetId,
    // Since systemd 263 only
    #[serde(rename = "currentVersion")]
    current_version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListTargetsReply {
    targets: Vec<Target>,
}

#[derive(Debug, ReplyError)]
#[zlink(interface = "io.systemd.SysUpdate")]
enum SysUpdateError {
    NoUpdateNeeded,
    NoSuchTarget,
}

#[proxy("io.systemd.SysUpdate")]
trait SysUpdateProxy {
    async fn check_new(
        &mut self,
        target: HostTarget,
    ) -> zlink::Result<Result<CheckNewReply, SysUpdateError>>;
    async fn list_targets(&mut self) -> zlink::Result<Result<ListTargetsReply, SysUpdateError>>;
}

/// Is there a usable sysupdate varlink service
fn is_unsupported(err: &zlink::Error) -> bool {
    const INTERACTIVE_AUTH_REQUIRED: &str = "io.systemd.InteractiveAuthenticationRequired";

    match err {
        zlink::Error::Io(e) => matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        ),
        zlink::Error::VarlinkService(e) => {
            matches!(
                **e,
                varlink_service::Error::InterfaceNotFound { .. }
                    | varlink_service::Error::PermissionDenied
            )
        }
        zlink::Error::UnknownErrorReply(name) => name.as_str() == INTERACTIVE_AUTH_REQUIRED,
        _ => false,
    }
}

fn map_error(err: zlink::Error) -> UpdateError {
    if is_unsupported(&err) {
        debug!("Updates unsupported due to '{err:}'");
        UpdateError::NotSupported(SYSUPDATE_INTERFACE.into())
    } else {
        err.into()
    }
}

pub struct SysupdateVarlinkUpdateChecker {
    address: PathBuf,
}

impl SysupdateVarlinkUpdateChecker {
    /// # Errors
    ///
    /// Never fails (but it's the impl's signature)
    #[allow(clippy::unused_async)]
    pub async fn new() -> Result<Self, UpdateError> {
        Ok(Self::with_address(SYSUPDATE_ADDRESS))
    }

    fn with_address(addr: impl Into<PathBuf>) -> Self {
        Self {
            address: addr.into(),
        }
    }

    /// # Errors
    ///
    /// Will return `Err` if the Varlink calls fail
    pub async fn check_for_updates(&self) -> Result<Option<UpdateInfo>, UpdateError> {
        timeout(CHECK_TIMEOUT, self.check_host())
            .await
            .map_err(|_| UpdateError::Failed("sysupdate check timed out".into()))?
    }

    async fn check_host(&self) -> Result<Option<UpdateInfo>, UpdateError> {
        trace!("Connecting to socket…");
        let mut conn = unix::connect(&self.address).await.map_err(map_error)?;

        let available = match conn
            .check_new(HostTarget { class: "host" })
            .await
            .map_err(map_error)?
        {
            Ok(reply) => reply.available,
            Err(SysUpdateError::NoUpdateNeeded) => return Ok(None),
            // No definitions for the host: nothing to update
            Err(SysUpdateError::NoSuchTarget) => {
                debug!("No host target");
                return Ok(None);
            }
        };

        // If the newest installed version is still pending reboot or partial
        // it is reported as available. Don't notify in this case.
        let targets = match conn.list_targets().await.map_err(map_error)? {
            Ok(reply) => reply.targets,
            Err(err) => return Err(UpdateError::Failed(format!("ListTargets failed: {err:?}"))),
        };
        let installed = targets
            .iter()
            .find(|t| t.id.class == "host")
            .and_then(|t| t.current_version.as_deref());
        if installed == Some(available.as_str()) {
            debug!("Version {available} is already installed");
            return Ok(None);
        }

        Ok(Some(UpdateInfo {
            version: available,
            description: "New system update available".into(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    use super::*;

    struct Mock {
        path: PathBuf,
        requests: Arc<Mutex<Vec<Value>>>,
    }

    impl Drop for Mock {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// Serves one connection, answering each NUL terminated request via `handler`.
    fn serve(name: &str, handler: impl Fn(&str) -> Value + Send + 'static) -> Mock {
        let path = std::env::temp_dir().join(format!(
            "phosh-os-updater-{}-{name}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);

        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                while let Some(pos) = buf.iter().position(|b| *b == 0) {
                    let msg: Vec<u8> = buf.drain(..=pos).collect();
                    let req: Value = serde_json::from_slice(&msg[..pos]).unwrap();
                    let method = req["method"].as_str().unwrap().to_owned();
                    seen.lock().unwrap().push(req);
                    let mut reply = serde_json::to_vec(&handler(&method)).unwrap();
                    reply.push(0);
                    stream.write_all(&reply).await.unwrap();
                }
            }
        });

        Mock { path, requests }
    }

    fn checked(mock: &Mock) -> SysupdateVarlinkUpdateChecker {
        SysupdateVarlinkUpdateChecker::with_address(&mock.path)
    }

    fn host_at(version: &str) -> Value {
        json!({"parameters": {"targets": [
            {"id": {"class": "machine", "name": "m"}, "currentVersion": "99"},
            {"id": {"class": "host"}, "currentVersion": version, "currentVersionIsPending": false},
        ]}})
    }

    #[tokio::test]
    async fn update_available() {
        let mock = serve("available", |m| match m {
            "io.systemd.SysUpdate.CheckNew" => json!({"parameters": {"available": "2"}}),
            "io.systemd.SysUpdate.ListTargets" => host_at("1"),
            _ => panic!("unexpected {m}"),
        });

        let update = checked(&mock).check_for_updates().await.unwrap().unwrap();
        assert_eq!(update.version, "2");

        assert_eq!(
            mock.requests.lock().unwrap()[0],
            json!({
                "method": "io.systemd.SysUpdate.CheckNew",
                "parameters": {"target": {"class": "host"}},
            })
        );
    }

    // systemd 262 has noe `currentVersion`
    #[tokio::test]
    async fn update_available_without_current_version() {
        let mock = serve("v262", |m| match m {
            "io.systemd.SysUpdate.CheckNew" => json!({"parameters": {"available": "2"}}),
            _ => json!({"parameters": {"targets": [{"id": {"class": "host", "name": null}}]}}),
        });

        let update = checked(&mock).check_for_updates().await.unwrap().unwrap();
        assert_eq!(update.version, "2");
    }

    #[tokio::test]
    async fn no_update_needed() {
        let mock = serve(
            "noupdate",
            |_| json!({"error": "io.systemd.SysUpdate.NoUpdateNeeded"}),
        );
        assert!(checked(&mock).check_for_updates().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn pending_version_is_not_new() {
        let mock = serve("pending", |m| match m {
            "io.systemd.SysUpdate.CheckNew" => json!({"parameters": {"available": "1"}}),
            _ => host_at("1"),
        });
        assert!(checked(&mock).check_for_updates().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn no_such_target() {
        let mock = serve(
            "notarget",
            |_| json!({"error": "io.systemd.SysUpdate.NoSuchTarget"}),
        );
        assert!(checked(&mock).check_for_updates().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn missing_socket_is_unsupported() {
        let checker = SysupdateVarlinkUpdateChecker::with_address("/nonexistent/sysupdate.sock");
        assert!(matches!(
            checker.check_for_updates().await,
            Err(UpdateError::NotSupported(_))
        ));
    }

    #[tokio::test]
    async fn missing_interface_is_unsupported() {
        let mock = serve("noiface", |_| {
            json!({
                "error": "org.varlink.service.InterfaceNotFound",
                "parameters": {"interface": "io.systemd.SysUpdate"},
            })
        });
        assert!(matches!(
            checked(&mock).check_for_updates().await,
            Err(UpdateError::NotSupported(_))
        ));
    }

    #[tokio::test]
    async fn unknown_error_is_failure() {
        let mock = serve(
            "unknown",
            |_| json!({"error": "io.systemd.SysUpdate.Bogus"}),
        );
        assert!(matches!(
            checked(&mock).check_for_updates().await,
            Err(UpdateError::Failed(_))
        ));
    }
}
