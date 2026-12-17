phosh_wwan_ctl_exe_name = 'phosh-wwan-ctl'

custom_target(
  phosh_wwan_ctl_exe_name,
  build_by_default: true,
  build_always_stale: true,
  console: true,
  install: true,
  install_dir: bin_dir,
  env: cargo_env,
  output: phosh_wwan_ctl_exe_name,
  command: [
    cargo,
    'build',
    cargo_args + ['-p', 'phosh-wwan-ctl'],
    '&&',
    'cp',
    meson.project_build_root() / 'target' / cargo_target / 'phosh-wwan-ctl',
    '@OUTPUT@',
  ],
)

phosh_osupdate_ctl_exe_name = 'phosh-osupdate-ctl'

custom_target(
  phosh_osupdate_ctl_exe_name,
  build_by_default: true,
  build_always_stale: true,
  console: true,
  install: true,
  install_dir: bin_dir,
  env: cargo_env,
  output: phosh_osupdate_ctl_exe_name,
  command: [
    cargo,
    'build',
    cargo_args + ['-p', 'phosh-osupdate-ctl'],
    '&&',
    'cp',
    meson.project_build_root() / 'target' / cargo_target / 'phosh-osupdate-ctl',
    '@OUTPUT@',
  ],
)
