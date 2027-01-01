# The Linux test bundle

An AppImage is one file that holds a whole program. This one is for testing Streamline on Linux without building it first. It isn't a release: nothing publishes it, and it doesn't update itself.

It runs on 64-bit Intel and AMD systems with a desktop, from Debian 12 and Ubuntu 24.04 on.

## Getting it

GitHub builds it in the workflow `Linux bundle`, on PRs that change the packaging and when somebody starts the workflow by hand (Actions, `Linux bundle`, `Run workflow`).

1. Open the run and download `streamline-appimage` at the bottom. You have to be signed in to GitHub, and it's gone after 7 days.
2. Unpack the zip and put the AppImage in a folder where it can stay.
3. Make it executable: `chmod +x Streamline_*.AppImage`. A file manager can do that too, in the properties of the file.
4. Double-click it.

An AppImage mounts itself with FUSE. The desktop versions of Debian and Ubuntu have what it needs, `fusermount3` from the package `fuse3`. Ubuntu 24.04 no longer has the older `libfuse2`, which many AppImages ask for. This one doesn't need it.

On a system without FUSE you can still start it, from a terminal:

```bash
STREAMLINE_HOST_TMPDIR="$TMPDIR" TMPDIR=~/.cache/com.streamlineradio.Streamline/appimage \
  ./Streamline_*.AppImage --appimage-extract-and-run
```

That unpacks everything into your own cache folder, about 370 MB. Streamline itself keeps using the temporary folder that you have now, which is what the first variable is for.

After such a start, the menu and `.slplugin` files start Streamline this way too, until you start it normally again. They use the same folder, in `$XDG_CACHE_HOME` if you have that and else in `~/.cache`.

The files stay there, and every version leaves its own. With Streamline closed you can remove them all: `rm -r ~/.cache/com.streamlineradio.Streamline/appimage`.

## Before you start another version

The AppImage uses the same library, settings and plugins as every other Streamline on your account, in `~/.local/share/com.streamlineradio.Streamline` (or in `$XDG_DATA_HOME`). When a newer version changes the database, that goes one way: an older Streamline then stops at the start, before it shows a window. So close Streamline and copy the folder first:

```bash
cp -a ~/.local/share/com.streamlineradio.Streamline ~/streamline-before-the-test
```

To go back, close Streamline and put the copy in its place. Without a copy there is still the backup that Streamline makes before it changes the database, next to it as `streamline.db.v<number>.bak`. Remove `streamline.db-wal` and `streamline.db-shm` if they are there, and rename the backup with the highest number to `streamline.db`. You lose what you changed after the backup.

## What it needs from your system

The AppImage has its own copy of nearly every library, WebKitGTK among them. A few have to match your graphics driver or your system and come from there: the C and C++ libraries, OpenGL, EGL, GBM and DRM, X11 and the Wayland client, ALSA, fontconfig, FreeType, HarfBuzz and FriBidi. A system with a desktop has them. The full list is in the AppImage as `usr/share/doc/streamline/system-libraries.txt`.

Your system updates don't reach the libraries in the AppImage. A security fix in WebKitGTK arrives with a newer AppImage.

## Sound

Streamline plays through PipeWire when it runs, and through PulseAudio otherwise. The AppImage has the client library of PipeWire, so it starts on a system that doesn't have it.

## Files it puts in your home folder

At the start the AppImage makes `.slplugin` files open in it. It writes these files, in `$XDG_DATA_HOME` or else in `~/.local/share`:

- `applications/com.streamlineradio.Streamline.desktop`, which also puts Streamline in the menu
- `icons/hicolor/256x256/apps/com.streamlineradio.Streamline.png`, the icon of that entry
- `mime/packages/com.streamlineradio.Streamline.xml`, the file type
- `icons/hicolor/<size>/mimetypes/application-x-streamline-plugin.png`, the icon of a `.slplugin` file, in sizes from 16 to 512 pixels

Then it has your system read them, with `update-mime-database` and `update-desktop-database`. Those two keep their own files in `mime` and `applications`. They come from the packages `shared-mime-info` and `desktop-file-utils`, which a desktop has.

It writes them again only when something changed: you moved the AppImage, you started one that writes other files, or one of the files is gone. If you chose another program for `.slplugin` files, that choice stays. When it can't write the files, there is a line about it in the log and Streamline starts as usual.

A development build never writes them.

To remove them, delete the AppImage and then run:

```bash
cd "${XDG_DATA_HOME:-$HOME/.local/share}"
rm -f applications/com.streamlineradio.Streamline.desktop mime/packages/com.streamlineradio.Streamline.xml \
  icons/hicolor/256x256/apps/com.streamlineradio.Streamline.png
rm -f icons/hicolor/{16x16,22x22,24x24,32x32,48x48,64x64,96x96,128x128,256x256,512x512}/mimetypes/application-x-streamline-plugin.png
touch -c icons/hicolor
update-mime-database mime
update-desktop-database applications
```

## Building it

`tools/appimage/build.sh` builds it into `target/release/bundle/appimage`. An AppImage runs on systems as old as the one it was built on, so the workflow builds it in a container with Debian 12. One that you build on a newer system is only for that system and newer ones. The packages that the build needs are in `.github/workflows/linux-bundle.yml`.

| File                              | What it does                                                                                        |
| --------------------------------- | --------------------------------------------------------------------------------------------------- |
| `tools/appimage/build.sh`         | Gets the tools and has the Tauri bundler make the AppImage                                          |
| `tools/appimage/pack.sh`          | The last step of the bundler: adds PipeWire and the licenses, and packs the file                    |
| `tools/appimage/AppRun`           | Starts Streamline, and keeps the environment of your system for the programs that Streamline starts |
| `tools/appimage/check.sh`         | Checks the AppImage on a clean system in the workflow                                               |
| `tools/appimage/tool-notices.txt` | The licenses and the sources of AppRun and the runtime                                              |
| `scripts/third-party-notices.ts`  | Collects the licenses of the crates and the npm packages                                            |
| `tools/appimage/tauri.conf.json`  | The settings of the bundler                                                                         |

`build.sh` checks the SHA-256 of every tool it downloads: AppRun, linuxdeploy, appimagetool and the runtime at the start of the AppImage. The build stops when the bundler gets a tool that isn't in that list. The packages of Debian aren't pinned: they are the ones that Debian 12 has on the day of the build, and apt checks their signatures. The container is `debian:12`, without a digest, for the same reason.

The workflow starts the AppImage on Debian 12, Ubuntu 24.04 and Ubuntu 26.04. It looks for the window, opens a plugin file through the desktop, and records what Streamline plays through PulseAudio and through PipeWire.

## Licenses

Streamline is AGPL-3.0-only. What comes with it, and where that is written down in the AppImage, in `usr/share/doc`:

- The libraries come from packages of Debian. `streamline/bundled-packages.txt` has the version and the source package of each, and `<package>/copyright` the license. Texts that a license file refers to are in `usr/share/common-licenses`. The build log shows the list too.
- The Rust crates are in `streamline/rust-crates.txt`, and the Rust standard library in `streamline/COPYRIGHT-library.html`.
- The npm packages in the UI are in `streamline/npm-packages.md`.
- AppRun, the GTK script of linuxdeploy and the runtime at the start of the AppImage are in `streamline/tool-notices.txt`, with their sources.

The build changes the Debian libraries in two ways. linuxdeploy strips the debug symbols and sets the RUNPATH, so that a library finds the others in the AppImage. The Tauri bundler replaces `/usr` in the WebKitGTK libraries by `././`, so that WebKitGTK finds its own programs there. The source code is Debian's: look up the source package and version from the list at [snapshot.debian.org](https://snapshot.debian.org), which keeps every version. The crates and npm packages are unchanged, and their versions are in `Cargo.lock` and `pnpm-lock.yaml`.

To look inside, run `./Streamline_*.AppImage --appimage-extract`. It unpacks everything into the folder `squashfs-root`.
