# MLV Player

A player for Magic Lantern raw video (`.MLV`). It opens a clip and plays it
straight away, with the camera's sensor defects repaired on the GPU. There is
no import or conversion step.

It is written in Rust on [wgpu](https://wgpu.rs), which uses Vulkan on Windows
and Linux and Metal on macOS, with DirectX 12 as the fallback on Windows.

## What it plays

- MLV v2.0 clips from Magic Lantern cameras: 10, 12, 14 and 16 bit, uncompressed
  or lossless (LJ92), with or without sound, including clips split into
  `.M00`, `.M01` and so on.
- Damaged or cut-off recordings, as far as the data goes. Dropped frames are
  held so that sound stays in sync.
- Crop, 3x1 and 1x3 modes, shown with the right proportions.

Not supported: LZMA, delta and JPEG 2000 compressed MLVs, and `.mcraw`.

## Clips in Windows and in other players

On Windows, unzip the download and double-click `Install.cmd`. It needs no
administrator, and puts everything in your own user folder:

- A double click on an `.MLV` file plays it. If another program already opens
  MLV files, that choice stays; change it with **Open with**.
- File Explorer shows thumbnails.
- mpv, mpv.net and VLC open `.MLV` files too, with sound, seeking and all
  automatic fixes. Install again after adding one of these players.

Remove it under Settings > Apps, or with `mlv-player --uninstall`.

mpv and VLC can't develop raw video, so a small script in their settings folder
asks MLV Player to do it. MLV Player then offers the clip, to this computer
only, as a video file that is made while it is read. `mlv-player --serve
clip.MLV` prints the address of such a file, for any player that opens network
addresses. It closes half an hour after the last use.

On Linux and macOS, copy the scripts `mlv-player.lua` (to `scripts` in mpv's
settings folder) and `vlc-playlist.lua` (to `lua/playlist` in VLC's) and replace
`@PROGRAM@` with the path of `mlv-player`, and `@REPLY@` with a file VLC may
write to.

The Media Player app of Windows 11 can't be extended this way: it only opens a
fixed list of file types.

## Fixes

| Fix | Default |
| --- | --- |
| Focus pixels, with MLVApp's 283 maps built in | on |
| Hot and dead pixels, found automatically | on |
| Vertical stripes | when the clip needs it |
| Dual ISO | when the clip needs it |
| Dark frame, embedded in the clip or loaded from another | on if there is one |
| Chroma smoothing 2x2, 3x3, 5x5 | off |
| Row and column pattern noise | off |

Demosaicing is RCD, Malvar or bilinear. White balance, exposure, contrast,
saturation, sharpening, highlight rebuilding, tone curve and a `.cube` 3D LUT
are in the Adjust panel (`A`).

If a mode has no built-in focus pixel map, put a `.fpm` file from Magic Lantern
or MLVApp, named like `80000331_1808x1190.fpm`, beside the clip or the program.

## Keys

| Key | Action |
| --- | --- |
| Space, K | play or pause |
| Left, Right | one frame; with Shift, 5 seconds |
| J, L | 10 seconds back, forward |
| Home, End | first, last frame |
| Page Up, Page Down | previous, next clip in the folder |
| Up, Down, M | volume, mute |
| [ ] | slower, faster |
| Z, wheel, drag | actual pixels, zoom, move |
| X | all fixes on or off, to compare |
| A, I | adjustments, clip details |
| S | save the frame as PNG |
| F | full screen |
| O | open; dropping a file on the window works too |

## Command line

```
mlv-player --info clip.MLV
mlv-player --snapshot frame.png --frame 100 clip.MLV
mlv-player --y4m clip.MLV | vlc -
mlv-player --bench clip.MLV
```

`--y4m` turns a clip into plain video that VLC, mpv and FFmpeg can read, without
sound. Run `mlv-player --help` for the options. If the picture is wrong or the
window doesn't open, try another graphics API with `WGPU_BACKEND=dx12` or
`WGPU_BACKEND=vulkan`.

## Building

Install [Rust](https://rustup.rs), then:

```
cargo build --release
cargo test --release
```

The thumbnail add-on for Windows is built with `cargo build --release -p
mlv-explorer`.

Linux also needs the ALSA headers (`libasound2-dev`). The tests need a graphics
device, and a software one such as Mesa's llvmpipe will do. They write their own
clips; `mlv-synth` makes such clips by hand.

`tools/` holds the scripts that made the focus pixel maps and the camera table
from an MLVApp checkout.

## Licence and credits

GPL 3.0 or later. The focus pixel maps, the camera colour matrices and parts of
the repair methods come from [MLVApp](https://github.com/ilia3101/MLV-App) and
the Magic Lantern community. RCD demosaicing is by Luis Sanz Rodríguez.
