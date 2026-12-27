// SPDX-FileCopyrightText: 2026 Phosh.mobi e.V.
// SPDX-License-Identifier: GPL-3.0-or-later

//! The `mobi.phosh.OsUpdater` D-Bus API.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_channel::Sender;
use tokio::sync::oneshot;
use zbus::fdo::RequestNameFlags;
use zbus::object_server::InterfaceRef;
use zbus::{Connection, Variant, interface};

use crate::updater::{Feature, UpdateChecker, UpdateError};

const BUS_NAME: &str = "mobi.phosh.OsUpdater";
const PATH: &str = "/mobi/phosh/OsUpdater";

/// A `Blockers` bit: The connection is metered or we can't tell (yet)
pub const BLOCKER_METERED: u32 = 1 << 0;

/// `CheckForUpdates` flag:
const IGNORE_METERED: u32 = BLOCKER_METERED;

/// A client asked for an update check
pub struct CheckRequest {
    /// `BLOCKER_*` bits to ignore
    pub ignore: u32,
    /// Gets the result of the check
    pub reply: oneshot::Sender<zbus::fdo::Result<()>>,
}

/// Feature id to feature properties
type Features = HashMap<String, HashMap<String, Variant<'static>>>;

impl From<UpdateError> for zbus::fdo::Error {
    fn from(err: UpdateError) -> Self {
        match err {
            UpdateError::NotSupported(_) => Self::NotSupported(err.to_string()),
            UpdateError::Failed(_) => Self::Failed(err.to_string()),
            UpdateError::Timeout(_) => Self::Timeout(err.to_string()),
        }
    }
}

fn features_to_dbus(features: Vec<Feature>) -> Features {
    features
        .into_iter()
        .map(|f| {
            let props = HashMap::from([
                ("Description".to_owned(), Variant::from(f.description)),
                ("Documentation".to_owned(), Variant::from(f.documentation)),
                ("Enabled".to_owned(), Variant::from(f.enabled)),
            ]);
            (f.id, props)
        })
        .collect()
}

pub struct Manager {
    checker: UpdateChecker,
    requests: Sender<CheckRequest>,
    /// The version of the pending update if there is one
    update: Mutex<Option<String>>,
    blockers: AtomicU32,
}

#[interface(name = "mobi.phosh.OsUpdater")]
impl Manager {
    /// Is there an update available for installation?
    #[zbus(property)]
    fn update_available(&self) -> bool {
        self.update().is_some()
    }

    /// The new version
    #[zbus(property)]
    fn update_version(&self) -> String {
        self.update().clone().unwrap_or_default()
    }

    /// What keeps us from updating on our own
    #[zbus(property)]
    fn blockers(&self) -> u32 {
        self.blockers.load(Ordering::Relaxed)
    }

    /// The optional features of the host
    async fn list_features(&self) -> zbus::fdo::Result<Features> {
        Ok(features_to_dbus(self.checker.list_features().await?))
    }

    /// Check for updates now
    async fn check_for_updates(&self, flags: u32) -> zbus::fdo::Result<()> {
        if flags & !IGNORE_METERED != 0 {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "Unknown flags {:#x}",
                flags & !IGNORE_METERED
            )));
        }

        let gone = || zbus::fdo::Error::Failed("Update service is shutting down".into());
        let (reply, result) = oneshot::channel();
        self.requests
            .send(CheckRequest {
                ignore: flags,
                reply,
            })
            .await
            .map_err(|_| gone())?;
        result.await.map_err(|_| gone())?
    }
}

impl Manager {
    fn update(&self) -> MutexGuard<'_, Option<String>> {
        self.update.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Export the API on the session bus.
    ///
    /// # Errors
    ///
    /// Will return `Err` if the bus name can't be acquired, e.g. when another
    /// instance is running.
    pub async fn serve(
        checker: UpdateChecker,
        requests: Sender<CheckRequest>,
    ) -> zbus::Result<InterfaceRef<Self>> {
        let cnx = Connection::session().await?;
        let iface = Self::export(&cnx, checker, requests).await?;

        // Fail if we can't acquire the bus name
        cnx.request_name_with_flags(BUS_NAME, RequestNameFlags::DO_NOT_QUEUE)
            .await?;

        Ok(iface)
    }

    async fn export(
        cnx: &Connection,
        checker: UpdateChecker,
        requests: Sender<CheckRequest>,
    ) -> zbus::Result<InterfaceRef<Self>> {
        let server = cnx.object_server();
        server
            .at(
                PATH,
                Self {
                    checker,
                    requests,
                    update: Mutex::new(None),
                    // Until NetworkManager told us otherwise
                    blockers: AtomicU32::new(BLOCKER_METERED),
                },
            )
            .await?;
        server.interface::<_, Self>(PATH).await
    }

    /// Set the version of the pending update and notify listeners if
    /// it changed.
    ///
    /// # Errors
    ///
    /// Will return `Err` if emitting the property changes fails.
    pub async fn set_update(iface: &InterfaceRef<Self>, version: Option<&str>) -> zbus::Result<()> {
        let manager = iface.get().await;
        let was_available = {
            let mut update = manager.update();
            if update.as_deref() == version {
                return Ok(());
            }
            let was_available = update.is_some();
            *update = version.map(str::to_owned);
            was_available
        };

        let emitter = iface.signal_emitter();
        if was_available != version.is_some() {
            manager.update_available_changed(emitter).await?;
        }
        manager.update_version_changed(emitter).await
    }

    /// Set what keeps us from updating (`BLOCKER_*`) and notify listeners if
    /// it changed.
    ///
    /// # Errors
    ///
    /// Will return `Err` if emitting the property change fails.
    pub async fn set_blockers(iface: &InterfaceRef<Self>, blockers: u32) -> zbus::Result<()> {
        let manager = iface.get().await;
        if manager.blockers.swap(blockers, Ordering::Relaxed) == blockers {
            return Ok(());
        }

        manager.blockers_changed(iface.signal_emitter()).await
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use futures_lite::StreamExt;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;
    use zbus::connection::Builder;
    use zbus::fdo::{PropertiesChangedStream, PropertiesProxy};
    use zbus::names::InterfaceName;
    use zbus::{Guid, OwnedVariant};

    use super::*;

    const IFACE: &str = "mobi.phosh.OsUpdater";

    /// A varlink socket that answers the first request with `reply`
    struct Socket(PathBuf);

    impl Socket {
        fn new(name: &str, reply: &serde_json::Value) -> Self {
            let path = std::env::temp_dir().join(format!(
                "phosh-os-updater-{}-{name}.sock",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            let listener = UnixListener::bind(&path).unwrap();
            let mut reply = serde_json::to_vec(reply).unwrap();
            reply.push(0);

            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                // Requests end with a NUL byte
                loop {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 || buf[..n].contains(&0) {
                        break;
                    }
                }
                stream.write_all(&reply).await.unwrap();
                // Keep the stream open until the client is done
                let _ = stream.read(&mut buf).await;
            });

            Self(path)
        }
    }

    impl Drop for Socket {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// Server and client side of a peer to peer connection, no bus needed
    /// Nobody serves the check requests.
    async fn connect(checker: UpdateChecker) -> (Connection, InterfaceRef<Manager>) {
        connect_with_requests(checker, async_channel::bounded(1).0).await
    }

    async fn connect_with_requests(
        checker: UpdateChecker,
        requests: Sender<CheckRequest>,
    ) -> (Connection, InterfaceRef<Manager>) {
        let (server_stream, client_stream) = std::os::unix::net::UnixStream::pair().unwrap();
        server_stream.set_nonblocking(true).unwrap();
        client_stream.set_nonblocking(true).unwrap();
        let (server, client) = tokio::try_join!(
            Builder::unix_stream(server_stream)
                .server(Guid::generate())
                .p2p()
                .build(),
            Builder::unix_stream(client_stream).p2p().build(),
        )
        .unwrap();
        let iface = Manager::export(&server, checker, requests).await.unwrap();
        // The client needs the server to stay around
        std::mem::forget(server);
        (client, iface)
    }

    fn no_checker() -> UpdateChecker {
        UpdateChecker::with_address("/nonexistent/sysupdate.sock")
    }

    async fn properties(client: &Connection) -> PropertiesProxy<'_> {
        PropertiesProxy::builder(client)
            .destination(BUS_NAME)
            .path(PATH)
            .build()
            .await
            .unwrap()
    }

    async fn get(props: &PropertiesProxy<'_>, name: &str) -> OwnedVariant {
        props
            .get(InterfaceName::try_from(IFACE).unwrap(), name)
            .await
            .unwrap()
    }

    /// The sorted names of the properties of the next `PropertiesChanged`
    async fn next_changed(changed: &mut PropertiesChangedStream) -> Vec<String> {
        let signal = changed.next().await.unwrap();
        let args = signal.args().unwrap();
        let mut names: Vec<_> = args
            .changed_properties()
            .keys()
            .map(ToString::to_string)
            .collect();
        names.sort_unstable();
        names
    }

    // zbus emits one `PropertiesChanged` per property. Each assertion on the next
    // signal shows that nothing was emitted in between.
    #[tokio::test]
    async fn update_properties() {
        let (client, iface) = connect(no_checker()).await;
        let props = properties(&client).await;
        let mut changed = props.receive_properties_changed().await.unwrap();

        assert!(!bool::try_from(get(&props, "UpdateAvailable").await).unwrap());
        assert_eq!(
            String::try_from(get(&props, "UpdateVersion").await).unwrap(),
            ""
        );

        // New update: both change
        Manager::set_update(&iface, Some("42")).await.unwrap();
        assert_eq!(next_changed(&mut changed).await, ["UpdateAvailable"]);
        assert_eq!(next_changed(&mut changed).await, ["UpdateVersion"]);
        assert!(bool::try_from(get(&props, "UpdateAvailable").await).unwrap());
        assert_eq!(
            String::try_from(get(&props, "UpdateVersion").await).unwrap(),
            "42"
        );

        // Same version: nothing is emitted
        Manager::set_update(&iface, Some("42")).await.unwrap();
        // Newer version: only the version changes
        Manager::set_update(&iface, Some("43")).await.unwrap();
        assert_eq!(next_changed(&mut changed).await, ["UpdateVersion"]);
        assert_eq!(
            String::try_from(get(&props, "UpdateVersion").await).unwrap(),
            "43"
        );

        // Installed: both change back
        Manager::set_update(&iface, None).await.unwrap();
        assert_eq!(next_changed(&mut changed).await, ["UpdateAvailable"]);
        assert_eq!(next_changed(&mut changed).await, ["UpdateVersion"]);
        assert!(!bool::try_from(get(&props, "UpdateAvailable").await).unwrap());
        assert_eq!(
            String::try_from(get(&props, "UpdateVersion").await).unwrap(),
            ""
        );
    }

    #[tokio::test]
    async fn blockers_property() {
        let (client, iface) = connect(no_checker()).await;
        let props = properties(&client).await;
        let mut changed = props.receive_properties_changed().await.unwrap();

        // Metered until we know better
        assert_eq!(
            u32::try_from(get(&props, "Blockers").await).unwrap(),
            BLOCKER_METERED
        );

        Manager::set_blockers(&iface, 0).await.unwrap();
        assert_eq!(next_changed(&mut changed).await, ["Blockers"]);
        assert_eq!(u32::try_from(get(&props, "Blockers").await).unwrap(), 0);

        // Same value: nothing is emitted
        Manager::set_blockers(&iface, 0).await.unwrap();
        Manager::set_blockers(&iface, BLOCKER_METERED)
            .await
            .unwrap();
        assert_eq!(next_changed(&mut changed).await, ["Blockers"]);
        assert_eq!(
            u32::try_from(get(&props, "Blockers").await).unwrap(),
            BLOCKER_METERED
        );
    }

    async fn check_for_updates(client: &Connection, flags: u32) -> zbus::Result<()> {
        // Not hanging is part of the test
        tokio::time::timeout(
            Duration::from_secs(5),
            client.call_method(
                None::<&str>,
                PATH,
                Some(IFACE),
                "CheckForUpdates",
                &(flags,),
            ),
        )
        .await
        .expect("CheckForUpdates hangs")
        .map(|_| ())
    }

    #[tokio::test]
    async fn check_for_updates_publishes_result() {
        let (tx, rx) = async_channel::bounded(1);
        let (client, iface) = connect_with_requests(no_checker(), tx).await;
        let props = properties(&client).await;

        let main_loop = tokio::spawn(async move {
            let request = rx.recv().await.unwrap();
            assert_eq!(request.ignore, 0);
            Manager::set_update(&iface, Some("42")).await.unwrap();
            request.reply.send(Ok(())).unwrap();
        });

        check_for_updates(&client, 0).await.unwrap();
        main_loop.await.unwrap();
        // Already there when the call returns
        assert_eq!(
            String::try_from(get(&props, "UpdateVersion").await).unwrap(),
            "42"
        );
    }

    #[tokio::test]
    async fn check_for_updates_ignore_metered() {
        let (tx, rx) = async_channel::bounded(1);
        let (client, _iface) = connect_with_requests(no_checker(), tx).await;

        let main_loop = tokio::spawn(async move {
            let request = rx.recv().await.unwrap();
            assert_eq!(request.ignore, BLOCKER_METERED);
            request.reply.send(Ok(())).unwrap();
        });

        check_for_updates(&client, IGNORE_METERED).await.unwrap();
        main_loop.await.unwrap();
    }

    #[tokio::test]
    async fn check_for_updates_unknown_flags() {
        let (tx, rx) = async_channel::bounded(1);
        let (client, _iface) = connect_with_requests(no_checker(), tx).await;

        let err = check_for_updates(&client, IGNORE_METERED | 0x10)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, zbus::Error::FDO(e) if matches!(**e, zbus::fdo::Error::InvalidArgs(_))),
            "unexpected error {err:?}"
        );
        // Didn't get that far
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn check_for_updates_error_is_forwarded() {
        let (tx, rx) = async_channel::bounded(1);
        let (client, _iface) = connect_with_requests(no_checker(), tx).await;

        tokio::spawn(async move {
            let request = rx.recv().await.unwrap();
            let err = zbus::fdo::Error::NoNetwork("Offline".into());
            request.reply.send(Err(err)).unwrap();
        });

        let err = check_for_updates(&client, 0).await.unwrap_err();
        assert!(
            matches!(&err, zbus::Error::FDO(e) if matches!(**e, zbus::fdo::Error::NoNetwork(_))),
            "unexpected error {err:?}"
        );
    }

    #[tokio::test]
    async fn check_for_updates_without_main_loop() {
        let (tx, rx) = async_channel::bounded(1);
        let (client, _iface) = connect_with_requests(no_checker(), tx).await;
        drop(rx);

        let err = check_for_updates(&client, 0).await.unwrap_err();
        assert!(
            matches!(&err, zbus::Error::FDO(e) if matches!(**e, zbus::fdo::Error::Failed(_))),
            "unexpected error {err:?}"
        );
    }

    #[tokio::test]
    async fn list_features() {
        let socket = Socket::new(
            "manager-features",
            &json!({"parameters": {"features": [
                {
                    "id": "devel",
                    "description": "Development tools",
                    "documentation": ["https://example.com/devel", "man:devel(7)"],
                    "enabled": false,
                },
                {"id": "ai", "enabled": true},
            ]}}),
        );
        let (client, _iface) = connect(UpdateChecker::with_address(&socket.0)).await;

        let reply = client
            .call_method(None::<&str>, PATH, Some(IFACE), "ListFeatures", &())
            .await
            .unwrap();
        assert_eq!(reply.body().signature().to_string(), "a{sa{sv}}");
        let features: HashMap<String, HashMap<String, OwnedVariant>> =
            reply.body().deserialize().unwrap();

        assert_eq!(features.len(), 2);
        let devel = &features["devel"];
        assert_eq!(
            String::try_from(devel["Description"].try_clone().unwrap()).unwrap(),
            "Development tools"
        );
        assert_eq!(
            Vec::<String>::try_from(devel["Documentation"].try_clone().unwrap()).unwrap(),
            ["https://example.com/devel", "man:devel(7)"]
        );
        assert!(!bool::try_from(devel["Enabled"].try_clone().unwrap()).unwrap());
        let ai = &features["ai"];
        assert_eq!(
            String::try_from(ai["Description"].try_clone().unwrap()).unwrap(),
            ""
        );
        // Fields systemd omits are still there
        assert!(
            Vec::<String>::try_from(ai["Documentation"].try_clone().unwrap())
                .unwrap()
                .is_empty()
        );
        assert!(bool::try_from(ai["Enabled"].try_clone().unwrap()).unwrap());
    }

    #[test]
    fn update_errors_map_to_dbus_errors() {
        use zbus::fdo::Error;

        assert!(matches!(
            Error::from(UpdateError::Failed("x".into())),
            Error::Failed(_)
        ));
        assert!(matches!(
            Error::from(UpdateError::NotSupported("x".into())),
            Error::NotSupported(_)
        ));
        assert!(matches!(
            Error::from(UpdateError::Timeout("x".into())),
            Error::Timeout(_)
        ));
    }

    #[tokio::test]
    async fn list_features_without_sysupdate() {
        let (client, _iface) = connect(no_checker()).await;

        let err = client
            .call_method(None::<&str>, PATH, Some(IFACE), "ListFeatures", &())
            .await
            .unwrap_err();
        assert!(
            matches!(&err, zbus::Error::FDO(e) if matches!(**e, zbus::fdo::Error::NotSupported(_))),
            "unexpected error {err:?}"
        );
    }
}
