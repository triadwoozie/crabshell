# Packaging and release checklist

This directory holds downstream package definitions for `crabshell-cli`.

For user setup, see [install and run](https://w0x7y.dev/crabshell/docs/install.html) and the [preview requirements](https://w0x7y.dev/crabshell/docs/cli.html#preview), including labwc with `wlr-randr` as an alternative to Sway.

## Prebuilt GitHub releases

The [release workflow](../.github/workflows/release.yml) builds and uploads the CLI tarballs and `SHA256SUMS` when you push a matching `v<version>` tag. To rebuild an existing tag, use **Actions**, **release**, then **Run workflow**.

| Linux target                | Minimum glibc for the v1.4.0 binary |
| --------------------------- | ----------------------------------- |
| `x86_64-unknown-linux-gnu`  | 2.34                                |
| `aarch64-unknown-linux-gnu` | 2.39                                |

These floors are the highest required (non-weak) glibc symbol versions reported by `readelf --version-info` for the [v1.4.0 archives](https://github.com/w0x7y/crabshell/releases/tag/v1.4.0), after verifying them against `SHA256SUMS`. Check both binaries again when the build runners or toolchains change. A prebuilt CLI still needs the Rust toolchain and [system libraries](https://w0x7y.dev/crabshell/docs/install.html#requirements) to compile a config.

## Crates.io and desktop lockfiles

The archive workflow publishes GitHub releases. Publish the Cargo packages separately, in this order so each exact sibling dependency exists when Cargo verifies the next package:

1. `crabshell-reactive`
2. `crabshell-ui`
3. `crabshell-render`
4. `crabshell-wayland`
5. `crabshell-services`
6. Wait for those releases to resolve, then publish `crabshell` and `crabshell-cli`.

Once the new `crabshell` version resolves from crates.io, update the dependency in each `desktops/*/Cargo.toml` and run `cargo update --manifest-path desktops/<name>/Cargo.toml` to refresh each preset's lockfile. Keep both files in sync.

## Arch Linux (AUR)

Files live in `packaging/aur/crabshell-cli/`. To publish or update the AUR package from an Arch machine with your AUR SSH key configured:

```sh
git clone ssh://aur@aur.archlinux.org/crabshell-cli.git /tmp/aur-crabshell-cli
cp packaging/aur/crabshell-cli/PKGBUILD /tmp/aur-crabshell-cli/
cd /tmp/aur-crabshell-cli
updpkgsums
makepkg --printsrcinfo > .SRCINFO
# Test a clean build locally before pushing
makepkg -s
git add PKGBUILD .SRCINFO
git commit -m "crabshell-cli <version>-1"
git push
```

Keep `packaging/aur/crabshell-cli/PKGBUILD` and `.SRCINFO` in sync with each tagged release.

## Nix flake

The repository root contains `flake.nix` providing `packages.<sys>.crabshell-cli` (default), `apps.<sys>.default`, `overlays.default`, and `devShells.<sys>.default`.

On a machine with Nix flakes enabled, verify and lock it:

```sh
nix flake update
nix flake check
nix build
```

> [!NOTE]
> Crabshell's workspace pins `rust-version = "1.99"`. If `nixpkgs-unstable`'s `rustc` is older than that on a given machine, override `rustPlatform` with `rust-overlay` or use a newer `nixpkgs` revision.
