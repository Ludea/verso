# Verso

[![project chat](https://img.shields.io/badge/zulip-57a7ff?style=for-the-badge&labelColor=555555&logo=zulip)](https://versotile.zulipchat.com/)

A web browser that plays old world blues to build new world hope.

<img src="https://github.com/user-attachments/assets/ca124b2b-c54c-4796-b2cb-0819228495b6" width="600" />

Verso is a web browser built on top of the [Servo](https://servo.org/) web engine. We aim to explore embedding solutions for Servo while growing it into a mature browser one day.
This means we want to experiment with multi-view and multi-window first and then build UI elements entirely from Servo itself. At the moment, [Servoshell](https://servo.org/download/) should provide a better user experience.

Verso is still under development. We don't accept feature requests at the moment, and the whole navigation workflow hasn't been polished yet, either. But if you are interested, feel free to open bug-fix PRs.

# Usage

## Getting Started

### Windows

- Install [scoop](https://scoop.sh/) and then install other tools:

```sh
scoop install git python uv llvm cmake curl
```

> You can also use chocolatey to install if you prefer it.

- Install the official GStreamer **MSVC x86_64 runtime and development** packages
  from the [GStreamer Windows downloads](https://gstreamer.freedesktop.org/download/).
  Both packages must use the MSVC toolchain to match Rust's Windows MSVC target.
  The GStreamer 1.26 MSVC installers use the system-wide Program Files location
  by default. Keep its bin directory on PATH when running Verso so its runtime
  DLLs and plugins can be found. The development installer provides the
  pkg-config and lib/pkgconfig metadata required at build time.

- Build & run:

```sh
cargo run
```

### MacOS

- Install [Xcode](https://developer.apple.com/xcode/)
- Install [Homebrew](https://brew.sh/) and then install other tools:

```sh
brew install cmake pkg-config harfbuzz uv
```

- Build & run:

```sh
cargo run
```

### Linux

#### Flatpak

For unified environment setup and package experience, we choose Flatpak to build the project from the start.
Please follow the [Flatpak Setup](https://flatpak.org/setup/) page to install Flatpak based on your distribution.

- Install flatpak runtimes and extensions:

```sh
flatpak install flathub org.freedesktop.Platform//24.08
flatpak install flathub org.freedesktop.Sdk//24.08
flatpak install flathub org.freedesktop.Sdk.Extension.rust-stable//24.08
flatpak install flathub org.freedesktop.Sdk.Extension.llvm18//24.08
```

- Generate manifests and build:
// TODO Exporting to a repository instead

```sh
python3 ./flatpak-cargo-generator.py ./Cargo.lock -o cargo-sources.json
flatpak-builder --user --install --force-clean target org.versotile.verso.yml
flatpak run org.versotile.verso
```

#### Video playback and hardware decoding

Verso uses Servo's GStreamer media backend on Linux, macOS, and Windows. On Linux, the
GStreamer plugins installed on the host determine which codecs and hardware
decoders are available. When the matching plugin and GPU driver are present,
GStreamer can select hardware decoders automatically (for example VA-API
through the `va` plugin, or V4L2 on supported devices).

For a native Linux build, install the distribution's GStreamer bad-plugins
package and the matching VA driver (for example Intel media-driver or Mesa's VA
driver). Check the available decoder elements with:

```sh
gst-inspect-1.0 va
gst-inspect-1.0 glsinkbin
gst-inspect-1.0 glupload
```

The `glsinkbin` and `glupload` elements are required for Servo's Unix GL
renderer. If `glsinkbin` is unavailable, Servo Media cannot create that renderer
and falls back to its regular CPU-mapped video path even if a hardware decoder
is installed.

Flatpak runs in a separate runtime: host GStreamer plugins are not automatically
visible inside the sandbox. The manifest grants DRI access, but hardware
decoding still depends on the matching Freedesktop Platform VA-API driver
extension being installed for the runtime. Check plugin availability from
inside the sandbox with:

```sh
flatpak run --command=sh org.versotile.verso -c 'gst-inspect-1.0 va'
```

Hardware decoding is dependent on the GPU, driver, codec/profile, and GStreamer
plugin versions. On Linux, Verso initializes Servo's Unix OpenGL media renderer:
GStreamer's `glsinkbin` exports video frames as GL texture IDs, which Servo
registers with WebRender as external images. This avoids the ordinary CPU-mapped
frame path when the GL renderer is active, but it does not prove end-to-end
zero-copy from a hardware decoder: GStreamer may still need to import, convert,
or copy a decoder buffer depending on the selected elements and driver.

On Windows, Verso now supplies the active Surfman ANGLE/EGL context and display
to Servo Media during startup. However, the published Servo Media 0.9 GStreamer
backend still selects its dummy GL renderer on Windows, so this handle setup
does not yet enable GPU texture sharing or prove accelerated presentation there.
The Windows video path must not be described as fully GPU-accelerated until the
GStreamer backend gains and exercises a Windows GL renderer. macOS currently
uses GStreamer's regular CPU-mapped presentation path; VideoToolbox may provide
hardware decoding when its GStreamer integration and the required codecs are
available, but that is not zero-copy presentation.
#### Nix

We also support building Verso in nix shell. But we don't bundle it in nix at the moment.

- For NixOS:

```sh
nix-shell shell.nix --run 'cargo r'
```

- For non-NixOS distributions:

```sh
nix-shell shell.nix --run 'nixGL cargo r'
```

If you prefer to build the project without any sandbox, please follow the instructions in [Servo book](https://book.servo.org/hacking/setting-up-your-environment.html#tools-for-linux) to bootstrap.
But please understand we don't triage any build issue without flatpak or nix setup.

## Nightly Release

Nightly releases built with CrabNebula Cloud can be found at [releases](https://web.crabnebula.cloud/verso/verso-nightly/releases).

> Packages are unsigned currently. If you have problem opening the app on macOS, try `xattr -d com.apple.quarantine /Applications/verso.app` after installation.

## Future Work

- Multi-window support.
- Enable multiprocess mode.
- Enable sandbox in all platforms.
