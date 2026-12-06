# Nodus Desktop

A native Rust and GPUI client for Nodus. The Linux build runs on Wayland. It opens a local Markdown workspace with Source, Preview and Split views. Pairing with a Nodus server gives you a searchable **read-only** library. Server writes and conflict resolution are currently available only in isolated test builds.

## Linux development build

Use the Rust toolchain in `rust-toolchain.toml` and keep `Cargo.lock`. Build and run the default tests from the repository root:

```sh
cargo build --release --locked
cargo test --release --locked
./target/release/nodus-desktop
```

Run the app in a Wayland session with a working Vulkan driver. Pairing also needs an unlocked Secret Service keyring. The default tests do not need your real note library. The ignored GUI and server tests require private profiles and dedicated fixtures; do not run them against production.

## Install on Arch Linux or CachyOS (x86-64)

Build a pacman package from the current **committed** checkout as a regular user:

```sh
bash packaging/arch/build.sh
```

The script packages `HEAD`, not uncommitted changes. It requires `base-devel`, Git, rustup, and the dependencies in `packaging/arch/PKGBUILD`. Missing system packages are reported by `makepkg`, not installed by the script. Cargo needs network access on the first build unless the required crates and toolchain are already cached.

The package is written to `dist/`. Install that file with `pacman -U <path-to-package>` as an administrator on each compatible system. Launch **Nodus Desktop** from the application menu or run `nodus-desktop` in a terminal. For GitHub Actions, a maintainer can copy `packaging/ci/arch.yml` to `.github/workflows/arch.yml` and commit it with workflow permissions. Once enabled, it builds the package on pushes to `main` and uploads a downloadable build artifact. There is no pacman repository, AUR entry or automatic updater.

macOS packaging is not available yet.

## Data and licensing

Sample drafts use `$XDG_STATE_HOME/nodus-desktop-samples` (default: `~/.local/state/nodus-desktop-samples`). The paired mirror is separate. Do not commit profiles, private keyrings, pairing codes or certificates, even for tests. A `.gitignore` is not a secret scanner.

The application source is licensed under [MIT](LICENSE). Dependencies have their own licenses.
