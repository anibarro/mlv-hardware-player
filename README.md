# MLV Player

A player for Magic Lantern raw video (`.MLV`) on Windows, macOS and Linux. It opens a
clip and plays it straight away, with the camera's sensor defects repaired on
the graphics card. There is no import or conversion step.

![The player with a clip open](docs/images/player.jpg)

**[Download the latest version](https://github.com/anibarro/mlv-hardware-player/releases/latest)**
for Windows (64 bit), for Mac (Apple and Intel processors, macOS 11 or later) or
for Linux (one file for all common distributions; 64 bit Intel and AMD, or ARM such
as the Raspberry Pi 5 with the 64 bit system).
The **[user guide](docs/guide.md)** explains how to install and use it.

## What it does

- Plays 10, 12, 14 and 16 bit clips, uncompressed or lossless, with sound.
- Repairs focus pixels, hot and dead pixels and vertical stripes by itself, and
  merges dual ISO clips.
- Adjusts exposure, white balance, contrast and colour while the clip plays, and
  loads `.cube` LUTs.
- Shows thumbnails and clip details in File Explorer and Finder, and thumbnails in
  several Linux file managers.
- Steps by frame, zooms to actual pixels and saves a frame as PNG.

LZMA, delta and JPEG 2000 compressed MLVs and `.mcraw` files don't open. See the
[known limits](docs/guide.md#known-limits).

![The adjustments and the clip details](docs/images/adjust.jpg)

It is written in Rust on [wgpu](https://wgpu.rs), which uses Vulkan on Windows
and Linux and Metal on macOS, with DirectX 12 as the fallback on Windows.

## Building

Install [Rust](https://rustup.rs), then:

```
cargo build --release
cargo test --release
```

The Windows setup program packs the player and the File Explorer add-on, so it is
built last:

```
cargo build --release
cargo build --release -p mlv-explorer
cargo build --release -p mlv-setup
```

Linux also needs the ALSA headers (`libasound2-dev`). The Linux download, which
runs on other distributions too, is made with Docker on any of them:

```
linux/make-appimage.sh MLV-Player-<version>-Linux.AppImage
linux/make-appimage.sh MLV-Player-<version>-Linux-ARM64.AppImage aarch64
```

The tests need a graphics
device, and a software one such as Mesa's llvmpipe will do. They write their own
clips; `mlv-synth` makes such clips by hand.

`tools/` holds the scripts that made the focus pixel maps and the camera table
from an MLVApp checkout, and the fonts.

## Releasing

Raise the version in `Cargo.toml` and write `docs/releases/<version>.md`. Build all
programs from one commit: the Linux files as above, and Windows and macOS with the
`build` workflow, started by hand with `windows-and-macos`. To save the Windows part,
build the setup program with MinGW on Linux (`--target x86_64-pc-windows-gnu`) and
start the workflow with `macos-universal`. Then publish the files:

```
gh run download RUN
gh release create v<version> FILES --target COMMIT --notes-file docs/releases/<version>.md
```

## Licence and credits

[GPL 3.0 or later](LICENSE). The focus pixel maps, the camera colour matrices and parts of
the repair methods come from [MLVApp](https://github.com/ilia3101/MLV-App) and
the Magic Lantern community. RCD demosaicing is by Luis Sanz Rodríguez.
The interface uses the fonts [Inter](https://rsms.me/inter/) (SIL Open Font
License) and [Phosphor](https://phosphoricons.com) (MIT). The libraries inside the
program are listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
