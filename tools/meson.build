wwanctl_exe_name = 'wwanctl'

custom_target(
  wwanctl_exe_name,
  build_by_default: true,
  build_always_stale: true,
  console: true,
  install: true,
  install_dir: bin_dir,
  env: cargo_env,
  output: wwanctl_exe_name,
  command: [
    cargo,
    'build',
    cargo_args + ['-p', 'wwanctl'],
    '&&',
    'cp',
    meson.project_build_root() / 'target' / cargo_target / 'wwanctl',
    '@OUTPUT@',
  ],
)
