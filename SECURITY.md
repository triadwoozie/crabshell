# Security policy

## Supported versions

Security fixes are released on the latest `1.x` minor line.

| Version                                         | Supported |
| ----------------------------------------------- | --------- |
| Latest 1.x minor line                           | Yes       |
| Earlier 1.x minor lines and releases before 1.0 | No        |

## Reporting a vulnerability

Report security issues privately through GitHub's advisory form:

<https://github.com/w0x7y/crabshell/security/advisories/new>

Please do not open a public issue for security bugs, especially those involving:

- `cx.pam` lock-screen authentication or `crabshell setup lock`
- `cx.polkit` authentication agents or `crabshell setup greeter`
- The shell IPC socket (`crabshell ipc`), supervisor control socket, or reload handoff
- Untrusted external input (tray pixmaps, icons, D-Bus messages, notifications, desktop entries, images, or WGSL shaders)

Include a minimal reproduction, affected Crabshell version (`crabshell --version` and your config's `Cargo.lock` entry), compositor, and distro when possible.

## Known security limits

- `nonstick` 0.1.2 frees its internal copy of a PAM password answer without zeroing it, and does not run `pam_setcred`. Both are tracked upstream; see [Known limits](https://w0x7y.dev/crabshell/docs/limits.html#logins).
- Every workspace crate but `crabshell-render` uses `#![forbid(unsafe_code)]`. The Hyprland protocol bindings that `wayland-scanner` generates in `crabshell-wayland` hold `unsafe` the lint doesn't see. `crabshell-render` uses `#![deny(unsafe_code)]` with one exception, a call to glibc's `malloc_trim(0)` in `src/trim.rs`.
