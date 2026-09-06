subdir('src')

service = 'phosh-wwan-monitor'
custom_target(
  wwan_exe_name,
  build_by_default: true,
  build_always_stale: true,
  console: true,
  install: true,
  install_dir: libexec_dir,
  env: cargo_env,
  output: wwan_exe_name,
  command: [
    cargo,
    'build',
    cargo_args + ['-p', service],
    '&&',
    'cp',
    meson.project_build_root() / 'target' / cargo_target / service,
    '@OUTPUT@',
  ],
)
