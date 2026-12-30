# MLV Player user guide

- [Installing on Windows](#installing-on-windows)
- [Installing on a Mac](#installing-on-a-mac)
- [Installing on Linux](#installing-on-linux)
- [Playing clips](#playing-clips)
- [Keys](#keys)
- [Picture adjustments](#picture-adjustments)
- [Sensor fixes](#sensor-fixes)
- [Supported clips and cameras](#supported-clips-and-cameras)
- [Known limits](#known-limits)
- [If something goes wrong](#if-something-goes-wrong)
- [Command line](#command-line)

## Installing on Windows

1. Download `MLV-Player-<version>-Windows-Setup.exe` from the
   [latest release](https://github.com/anibarro/mlv-hardware-player/releases/latest)
   and run it.
2. The program isn't signed, so Windows may show "Windows protected your PC".
   Click **More info**, then **Run anyway**.
3. Choose whether `.MLV` files should open with the player.
4. Choose whether File Explorer should show clip details (see below).

The player is copied to `%LOCALAPPDATA%\Programs\MLV Player`, which needs no
administrator. You can delete the setup file afterwards. To update, run the
setup of the new version. To change your choices, run the setup again.

File Explorer shows thumbnails of your clips after installing.

**Clip details in File Explorer.** If you tick this box, the details pane and the
Properties window show the length, size, frame rate, camera, lens and exposure of
a clip. It is off at first, because Windows only accepts it for the whole
computer: it asks for an administrator and puts one file in
`%ProgramFiles%\MLV Player`.

**Removing it.** Go to Settings > Apps, find MLV Player and choose Uninstall. If
clip details are on, Windows asks for an administrator once more. Your clips stay
where they are.

**From a script.** `--quiet` after the name of the setup file installs without
asking, and `--no-association` leaves `.MLV` files alone.
`mlv-player --uninstall --quiet` removes the player. Neither changes the clip
details, which need an administrator.

## Installing on a Mac

1. Download `MLV-Player-<version>-Mac.zip` from the
   [latest release](https://github.com/anibarro/mlv-hardware-player/releases/latest)
   and unzip it.
2. Drag **MLV Player** to the Applications folder, and replace the old one if you
   are updating.
3. Open it. The program isn't registered with Apple, so macOS blocks it the first
   time. Close the message.
4. Go to System Settings > Privacy & Security, scroll down and click
   **Open Anyway**.

After that it opens normally, also with a double click on an `.MLV` file. It runs
on Apple and Intel processors, from macOS 11 on.

Opening it from the Applications folder also adds to Finder:

- **Thumbnails** of `.MLV` clips. After installing or updating, leave the player
  open for about 10 seconds, then close and reopen the folder. The player clears
  macOS's saved thumbnails once, so those of other files may take a moment to
  come back.
- **Clip details.** The preview pane shows the size and length. The frame rate,
  camera, lens and exposure are in the Get Info window, under More Info. To have
  them in the pane too, select a clip and choose View > Show Preview Options.

The details come from Spotlight, so they are missing on disks that Spotlight
doesn't index. Clips that were there before the player can take a few minutes to
get them. Leave the player open meanwhile.

**Removing it.** Move MLV Player from Applications to the Bin.

## Installing on Linux

One file runs on all common distributions from about 2018 on: Ubuntu, Debian,
Fedora, Mint, Arch, openSUSE, Raspberry Pi OS (64 bit) and others. The
exceptions are distributions without glibc, such as Alpine, and NixOS, which
needs `appimage-run`.

1. Download the file for your processor from the
   [latest release](https://github.com/anibarro/mlv-hardware-player/releases/latest):
   `MLV-Player-<version>-Linux.AppImage` for 64 bit Intel and AMD, or
   `MLV-Player-<version>-Linux-ARM64.AppImage` for 64 bit ARM, such as the
   Raspberry Pi 5.
2. Allow it to run: right-click it, choose Properties and turn on
   **Executable as Program** (the name differs between desktops). Or in a
   terminal: `chmod +x MLV-Player-*.AppImage`
3. Open it with a double click. It already plays clips now.
4. Click **Install on this computer** to add it to your applications menu and to
   open `.MLV` files with a double click. You can delete the downloaded file
   afterwards.

It needs no administrator: the player is copied to `~/.local/share/mlv-player`.
To update, open the new version and click **Update the installed player**.

**Thumbnails.** Once the player is installed, Raspberry Pi OS's file manager
(PCManFM) shows thumbnails of your clips. Close all its windows and open it again
after installing. File managers that use the same thumbnail system may show them
too, but this hasn't been tried, and GNOME's and KDE's probably don't.

**Raspberry Pi 5.** It needs the 64 bit version of Raspberry Pi OS. Its graphics
chip is much weaker than a computer's, so the player starts there with **Play at
half size** on, Sensor fixes and Rebuild clipped highlights off, and Demosaic on
Fast. If you see regular dots, turn Sensor fixes on. They also merge dual ISO clips,
which has less noise and more detail. Clips wider or higher than 4096 pixels don't
open.

**Removing it.** Right-click MLV Player in the applications menu and choose
**Uninstall**, or run `~/.local/share/mlv-player/AppRun --uninstall`.

**From a script.** `--install` installs without opening a window, and
`--uninstall --quiet` removes the player without asking.

## Playing clips

Open a clip with a double click, with the folder button, or by dropping it on the
window (on Linux only with X11, not with Wayland). A recording that is split into `.MLV`, `.M00`, `.M01` and so on plays as
one clip if the files are in the same folder. Open the `.MLV` file.

The controls float over the picture and hide while a clip plays. Move the mouse
to bring them back. Click the picture to play or pause, and double-click it for
full screen. In a narrow window some buttons disappear, but their keys still work.

If the computer can't keep up, the player skips frames so that sound stays in
sync. The clip details (`I`) show how many were skipped and which graphics card
is used. **Play at half size** and Demosaic on Fast, both in the Adjust panel, lighten
the work.

## Keys

| Key | Action |
| --- | --- |
| Space, K | play or pause |
| Left, Right | one frame; with Shift, 5 seconds |
| J, L | 10 seconds back, forward |
| Home, End | first, last frame |
| Page Up, Page Down | previous, next clip in the folder |
| Up, Down, M | volume, mute |
| [ ] | slower, faster (0.25x to 4x) |
| Z, wheel, drag | actual pixels, zoom, move |
| X | all fixes on or off, to compare |
| A, I | adjustments, clip details |
| S | save the frame as PNG |
| F, F11 | full screen; Escape leaves it |
| O | open |

## Picture adjustments

Press `A` to open the panel. Changes apply at once, also while playing. They
never change the clip, and they aren't stored for the next time.

| Setting | What it does |
| --- | --- |
| Exposure | brightens or darkens, in stops |
| Contrast, Saturation, Sharpen | as in other programs |
| Temperature, Tint | white balance; **Camera** takes the camera's setting, **Auto** estimates it from the picture |
| Tone curve | Standard, Rec.709, Log (LogC3) or Linear |
| Rebuild clipped highlights | recovers detail where only some colours are overexposed |
| LUT | loads a `.cube` 3D LUT |

**Reset all** goes back to the start, and **Save picture** writes the current
frame as PNG.

## Sensor fixes

| Fix | What it repairs | At first |
| --- | --- | --- |
| Focus pixels | dots from the autofocus pixels of the EOS M, M2, 100D, 650D and 700D | on |
| Bad pixels | hot and dead pixels, found automatically | on |
| Vertical stripes | columns of different brightness | when the clip needs it |
| Dual ISO | merges the two exposures of a dual ISO clip; without it you see the base ISO only | when the clip needs it |
| Dark frame | subtracts a clip shot with the lens cap on | on if the clip contains one |
| Pattern noise | row and column noise in deep shadows | off |
| Chroma smooth | coloured specks: 2x2, 3x3 or 5x5 | off |

Press `X` to compare the picture with and without them. **Demosaic** sets how full
colour is made from the raw data: Fast (bilinear), Good (Malvar) or Best (RCD).

**Play at half size** makes playback smoother on a slow computer: clips play at half
their width and height, and turn to full quality as soon as you pause. Pattern noise,
Chroma smooth and zooming to actual pixels need every pixel, so with those clips play
at full size. Dual ISO clips are merged in a simpler way while they play. It is off at
first, except on the Raspberry Pi 5.

MLVApp's 283 focus pixel maps are built in. For a video mode without one, the
player computes the positions. The maps list every place where a focus pixel can be,
so the player looks at a few frames when it opens a clip and repairs only the ones
that are really off, which keeps fine detail clean. If dots remain, put a `.fpm` map from Magic
Lantern or MLVApp, named like `80000331_1808x1190.fpm`, beside the clip or beside
the program; everything in it is repaired.

## Supported clips and cameras

- MLV 2.0 clips with 10, 12, 14 or 16 bit, uncompressed or lossless (LJ92), with
  or without sound.
- Crop, 3x1 and 1x3 modes, shown with the right proportions.
- Damaged or cut-off recordings, as far as the data goes.
- Clips whose first frames don't fit the rest, because the camera was still
  switching modes. The player starts with the first good frame.

The player has colour data for these Canon cameras: 5D Mark II, 5D Mark III,
5D Mark IV, 5DS, 5DS R, 6D, 7D, 7D Mark II, 50D, 60D, 70D, 80D, 100D, 200D, 500D,
550D, 600D, 650D, 700D, 750D, 760D, 1100D, 1200D, 1300D, EOS M, M2 and
M6 Mark II. Clips from other cameras open too, but with approximate colours.

It has been tried on real clips from the EOS M, 1100D and 6D. The other cameras
use MLVApp's data and haven't been tried.

## Known limits

- LZMA, delta and JPEG 2000 compressed MLVs and `.mcraw` files don't open.
- There is no export, except single frames as PNG.
- Split recordings, dark frames and most cameras have only been tested with
  generated clips.
- Dual ISO clips can keep a few coloured specks on bright edges.
- On Windows, File Explorer sees only the first file of a split recording, so the
  length is left out for files close to 4 GB.
- On Linux, file managers show no clip details, and only some show thumbnails.
- On a Raspberry Pi, the player needs the 64 bit Raspberry Pi OS and has been tried
  on the Raspberry Pi 5 only.
- Finder adds black bars to the thumbnails on macOS 15.
- The programs aren't signed by Microsoft or notarised by Apple, hence the
  warnings when you first open them.

## If something goes wrong

**The window doesn't open, or the picture is wrong (Windows).** Update the
graphics driver. If that doesn't help, try another graphics API: open PowerShell
and enter

```
$env:WGPU_BACKEND = "dx12"
& "$env:LOCALAPPDATA\Programs\MLV Player\mlv-player.exe"
```

`vulkan` instead of `dx12` tries the other one.

**The window doesn't open (Linux).** Start the file from a terminal to see why.

- "No graphics card with Vulkan" means that the graphics driver lacks Vulkan. For
  Intel and AMD, install `mesa-vulkan-drivers` (Ubuntu, Debian, Fedora),
  `vulkan-radeon` or `vulkan-intel` (Arch), or `libvulkan_radeon` or
  `libvulkan_intel` (openSUSE). For NVIDIA, install NVIDIA's own driver.
- "exec: ... not found" on a Raspberry Pi means that it runs the 32 bit Raspberry Pi
  OS. The player needs the 64 bit one. `dpkg --print-architecture` shows `arm64` there,
  and `armhf` on the 32 bit system.
- "Cannot mount AppImage" means that FUSE is missing. Add
  `--appimage-extract-and-run --install` after the name of the file. The installed
  player doesn't need FUSE.

**No clip details in File Explorer.** Sign out of Windows and back in.

**No thumbnails in Finder, or tiny ones.** Check that MLV Player is in the
Applications folder and open it for 10 seconds. If they are still missing,
restart the Mac.

**Windows opens clips with another program.** Right-click a clip, choose
Open with > Choose another app, pick MLV Player and then Always.

**Something else.** [Report it](https://github.com/anibarro/mlv-hardware-player/issues)
with your system, graphics card, camera and the clip details the player shows
(`I`).

## Command line

```
mlv-player clip.MLV
mlv-player --info clip.MLV
mlv-player --snapshot frame.png --frame 100 clip.MLV
mlv-player --bench clip.MLV
```

`mlv-player --help` lists all options. On Windows the program is in
`%LOCALAPPDATA%\Programs\MLV Player`, on a Mac it is
`/Applications/MLV Player.app/Contents/MacOS/mlv-player`, and on Linux
`~/.local/share/mlv-player/AppRun`.
