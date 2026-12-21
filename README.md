# Phosh Session Services

A set of services to run in Phosh's session

## Getting Started

phosh-session-services are written in Rust, so they need a standard
Rust development setup. Meson is used as build system to help in
configuring files.

First, setup and compile the project.

```sh
$ meson setup build
$ meson compile build
```

## The Session services

This project ships several session servies that are used within the
Phosh project but may be useful to other projects too. These are the
services:

### Syncbus

Syncbus is a D-Bus server for [Syncthing](https://syncthing.net/). It exposes
few functionalities of Syncthing through D-Bus properties and methods.

This server is based on the v2.0.0 of Syncthing [REST API](https://docs.syncthing.net/v2.0.0/dev/rest.html).

#### Prerequisites

Syncbus requires a few runtime dependencies.

1. Syncthing must be configured to be available via HTTP API.
2. Systemd with a `syncthing.service` unit to manage Syncthing.

#### Getting Started

To run the server from the sourc tree use:

```sh
$ build/phosh-syncbus/phosh-syncbus
```

You can use [`RUST_LOG`][] to configure logging. For example, to
enable debug logging, use `RUST_LOG=debug`.

```sh
$ RUST_LOG=debug build/phosh-syncbus/phosh-syncbus
```

#### Demo

Syncbus comes with a simple demo written in
[Adwaita](https://gnome.pages.gitlab.gnome.org/libadwaita/). It is meant to
demonstrate the different APIs of the server.

![](./data/screenshots/demo-1.png)

The demo can be built by enabling `demo` option on Meson.

```sh
$ meson configure build -Ddemo=true
$ meosn compile -C build
```

As the demo communicates with the D-Bus server, you need to have the server
running before the demo is launched.

```sh
$ build/phosh-syncbus/phosh-syncbus &
$ build/demo/phosh-syncbus-demo
```

#### API

Please check [`docs/api.md`](./docs/api.md).

### Service and Interface Files

If `meson install` is used, a few helpful files are installed in the prefix. It
includes D-Bus service and Systemd unit file for Syncbus and D-Bus interface
descriptions of Syncbus.

```sh
$ meson install -C build
$ tree prefix
prefix
├── lib
│   └── x86_64-linux-gnu
│       └── systemd
│           └── user
│               └── phosh-syncbus.service
├── libexec
│   ├── phosh-syncbus
│   └── phosh-syncbus-demo
└── share
    └── dbus-1
        ├── interfaces
        │   ├── mobi.phosh.syncbus.Folder.xml
        │   └── mobi.phosh.syncbus.Manager.xml
        └── services
            └── mobi.phosh.syncbus.service
```

### Phosh OS Updater

phosh-os-updater indicates when new OS updates are available. It uses
the varlink API present in systemd v262 and later for that.

It exports the `mobi.phosh.OsUpdater` interface at `/mobi/phosh/OsUpdater`
to inform clients about availble OS updates and features:

```sh
busctl --user introspect mobi.phosh.OsUpdater /mobi/phosh/OsUpdater
busctl --user get-property mobi.phosh.OsUpdater /mobi/phosh/OsUpdater mobi.phosh.OsUpdater UpdateVersion
busctl --user call mobi.phosh.OsUpdater /mobi/phosh/OsUpdater mobi.phosh.OsUpdater ListFeatures
```

or use `phosh-osupdate-ctl status` and `phosh-osupdate-ctl features`.

You can use [`RUST_LOG`][] to configure logging. For example, to
enable trace logging for only our modules use:

```sh
RUST_LOG=phosh_os_updater=trace,phosh_session_services=trace phosh-os-updater
```

### Phosh Push Distributor

phosh-push-distributor distributes unified push notifications to
clients using unified push. The main configuration file is at
`~/.config/phosh-push-distributor/config.toml`:

```toml
default_provider = 'ntfy'

[ntfy]
server = 'https://ntfy.example.com'
```

Secrets are stored in the user's keyring. State is kept in
`~/.local/state/phosh-push-distributor/`.

You can use [`RUST_LOG`][] to configure logging:

```sh
RUST_LOG=phosh_push_distributor=trace phosh-push-distributor
```

### Phosh Wwan Monitor

The wwan monitor tracks mobile data usage and warns when hitting a limit. To
introspect the DBus interface use

```sh
# Introspect main interface
busctl --user introspect mobi.phosh.Wwan /mobi/phosh/Wwan
# See managed SIM cards
busctl --user call mobi.phosh.Wwan /mobi/phosh/Wwan org.freedesktop.DBus.ObjectManager GetManagedObjects
# Introspect a SIM by ICCID
busctl --user introspect mobi.phosh.Wwan /mobi/phosh/Wwan/Sim/<iccid>
```

or use `phosh-wwan-ctl`.

You can use [`RUST_LOG`][] to configure logging:

```sh
RUST_LOG=phosh_wwan_monitor=debug phosh-wwan-monitor
```

## i18n

To regenerate the files for translation use

```sh
meson compile -C  _build phosh-session-services-pot
meson compile -C  _build phosh-session-services-update-po
```

## Getting in Touch

Please use [`phosh.mobi`](https://matrix.to/#/#phosh:phosh.mobi) Matrix channel
to communicate with the developers.

[`RUST_LOG`]: https://docs.rs/env_logger/latest/env_logger/#enabling-logging
