mod update_info;
pub use update_info::{UpdateError, UpdateInfo};

#[cfg(feature = "systemd-varlink-sysupdate")]
mod sysupdate_varlink;

#[cfg(feature = "systemd-varlink-sysupdate")]
pub use sysupdate_varlink::SysupdateVarlinkUpdateChecker as UpdateChecker;

#[cfg(all(
    feature = "systemd-dbus-sysupdate1",
    not(feature = "systemd-varlink-sysupdate")
))]
mod sysupdate1;

#[cfg(all(
    feature = "systemd-dbus-sysupdate1",
    not(feature = "systemd-varlink-sysupdate")
))]
pub use sysupdate1::Sysupdate1UpdateChecker as UpdateChecker;
