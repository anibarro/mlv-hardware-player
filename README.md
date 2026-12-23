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

## Installing on Windows

Run `mlv-player-setup.exe`. It copies the player to
`%LOCALAPPDATA%\Programs\MLV Player`, which needs no administrator, and the
setup file can be deleted afterwards. It adds:

- an entry in the Start menu, and one under Settings > Apps to remove it again;
- thumbnails of `.MLV` clips in File Explorer;
- if you leave the box ticked, `.MLV` files open in the player with a double
  click. Run the setup again to change that;
- if you tick the box for it, the length, size, frame rate, camera, lens and
  exposure of a selected clip in File Explorer's details pane and Properties
  window. This is off at first. Windows only accepts it for the whole computer,
  so this part asks for an administrator and puts one file in
  `%ProgramFiles%\MLV Player`.

`mlv-player-setup --quiet` installs without asking, and `--no-association`
leaves `.MLV` files alone. Neither it nor `mlv-player --uninstall --quiet`
changes the clip details, which need an administrator.

## Installing on a Mac

Unzip the download and drag **MLV Player** to the Applications folder. It runs
on Apple and Intel processors, from macOS 11 on.

The program isn't registered with Apple, so macOS blocks it the first time. Open
it once, close the message, then go to System Settings > Privacy & Security,
scroll down and click **Open Anyway**. After that it opens normally, also with a
double click on an `.MLV` file.

Opening it once also adds to Finder:

- thumbnails of `.MLV` clips;
- the size and length of a clip in the preview pane, and also the frame rate,
  camera, lens and exposure in the Get Info window, under More Info. View > Show
  Preview Options, with a clip selected, adds those to the pane too.

The details come from Spotlight. They are missing on disks that Spotlight
doesn't index, and take a few minutes to appear for clips that were there
before the player.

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

The controls hide while a clip plays. Move the mouse to bring them back.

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
mlv-player --bench clip.MLV
```

Run `mlv-player --help` for the options. If the picture is wrong or the
window doesn't open, try another graphics API with `WGPU_BACKEND=dx12` or
`WGPU_BACKEND=vulkan`.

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

Linux also needs the ALSA headers (`libasound2-dev`). The tests need a graphics
device, and a software one such as Mesa's llvmpipe will do. They write their own
clips; `mlv-synth` makes such clips by hand.

`tools/` holds the scripts that made the focus pixel maps and the camera table
from an MLVApp checkout, and the fonts.

## Licence and credits

GPL 3.0 or later. The focus pixel maps, the camera colour matrices and parts of
the repair methods come from [MLVApp](https://github.com/ilia3101/MLV-App) and
the Magic Lantern community. RCD demosaicing is by Luis Sanz Rodríguez.
The interface uses the fonts [Inter](https://rsms.me/inter/) (SIL Open Font
License) and [Phosphor](https://phosphoricons.com) (MIT).
