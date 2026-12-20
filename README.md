# Zenless launcher

Unofficial Linux launcher for an existing Global Windows installation of Zenless Zone Zero.
The UI uses [Zed GPUI](https://github.com/zed-industries/gpui) 0.3 and calls the
[Baysul updater](https://github.com/Baysul/zenless-updater) library on a worker thread.
Startup does not update or launch the game.

## Build and run

Keep the library-enabled updater checkout at `../zenless-updater`. This workspace already
includes the transfer controls in that checkout. For another checkout of the same base
(`f121a2b`), apply [zenless-updater.patch](zenless-updater.patch) once with
`git -C ../zenless-updater apply ../zenless-launcher/zenless-updater.patch`.
A CLI-only checkout lacks the Rust API.

Build with Rust 1.100.1 and the [GPUI Linux prerequisites](https://gpui.rs/docs/).
Run under X11 or Wayland with a working graphics driver and a desktop file picker portal.
Install Inter for the intended typography.

```sh
cargo build --release --locked
./target/release/zenless-launcher
```

Use the sliders at the top right to choose a game folder containing
`ZenlessZoneZero.exe`. The default is `~/Games/Zenless`. Drag the top edge to move the window.
Tab and Shift+Tab move between buttons. Enter or Space activates the focused control.

## Maintaining an installation

- **Check** reads the installation and reports versions, missing and changed files,
  estimated download, and staging space. It does not modify game files.
- **Update** and **Repair** prepare a plan targeting the current Global release. Repair
  also handles damaged installation metadata and installed resource groups. Inspect
  the plan before applying. Keep the game closed. Modified files may be replaced.
- **Pause** stops new chunks. An in-flight chunk can still finish. The window shows
  verified compressed bytes, the estimated total, a recent transfer rate and ETA.
  The estimate can change when the updater finds different reusable local data.
  The updater retains the installation lock while paused.
- **Resume** continues the same operation. **Cancel download** stops it and retains
  staged data for verification and reuse on a later run. During scanning or final
  verification use **Stop operation**. Cancellation waits for safe checkpoints.
  A successful update does not launch the game.

## Playing

- The Proton gear opens a single list of installed builds. The yellow check marks the
  selection. Use **Download more versions**, **Choose a file** or **Rescan** above the
  list. Update progress and removal confirmation appear in the affected row.
  Scroll past the builds to choose the **Compatibility data** folder.
- The launcher looks for official builds in every
  Steam library, `compatibilitytools.d` in the Steam folder (native, Flatpak or Snap),
  `STEAM_EXTRA_COMPAT_TOOLS_PATHS`, and system folders such as
  `/usr/share/steam/compatibilitytools.d`. Each build is checked before it can be chosen:
  Steam must start it through `proton`, the script and its interpreter must exist, a
  build named for a CPU level (for example `x86_64_v3`) must match this CPU, and its
  Wine must run `wine --version`. Builds that fail are shown with the reason, for
  example a Steam tool that is not Proton. Another `proton` file can be chosen and is
  checked the same way, and the check repeats before each launch. Without a choice, Proton
  Experimental is used if installed. The default compatibility data directory (parent
  of `pfx`) is `~/.local/share/zenless-launcher/compatdata`. Direct play uses Proton.
- **Download more versions** offers the Steam Proton forks that
  [ProtonPlus](https://github.com/Vysp3r/ProtonPlus) offers (GE-Proton, CachyOS,
  DW-Proton, Wineland, EM, Anime, RTSP, WE-Proton and HEVC), read from each project's
  GitHub releases. ProtonPlus has no list to download, so the launcher keeps its own.
  A build is installed only when you choose it. It is verified against GitHub's
  published SHA-256 digest, unpacked into `compatibilitytools.d` (Steam can use it too),
  checked like any other build, and then selected. Proton-Tkg is not offered because it
  ships as CI artifacts without checksums.
- Builds in your Steam `compatibilitytools.d` can be updated and uninstalled from the
  Proton gear. Update needs to know where a build came from: the launcher's own record
  (`.zenless-launcher.json`), ProtonPlus's record (`.protonplus`), or a folder named exactly
  like that fork's release archive. Opening the Proton gear checks GitHub for newer
  releases of those forks. A "Latest" folder (as ProtonPlus makes them) is replaced in place
  and keeps its Steam name, so Steam's per-game choices still apply. ProtonPlus's record is
  updated to match. A versioned build gets the new release in its own folder, the
  launcher switches to it, and the old folder is removed unless Steam games use it
  (read from Steam's `config/config.vdf`). Uninstall asks first and warns when Steam uses
  the build. Valve's builds and system packages are never modified.
- An optional trusted official launcher `.desktop` shortcut can be selected in launcher
  settings. Play uses that shortcut via `gio launch` when configured, until a runner is
  explicitly selected or ZZMI is enabled. The shortcut also has a separate open action.
- ZZMI is off by default. Turning it on sets it up: the launcher uses an XXMI folder it
  finds (`~/Games/*xxmi*`, its own `~/.local/share/zenless-launcher/xxmi`, or an XXMI
  install inside the Proton prefix), or downloads the portable
  [XXMI Launcher](https://github.com/SpectrumQT/XXMI-Launcher) with the XXMI libraries and
  the [ZZMI package](https://github.com/leotorrez/ZZMI-Package). Each download is checked
  against GitHub's SHA-256 digest and placed where XXMI's own Install button puts it.
  XXMI then checks the library signatures itself. **Use an existing folder** in the ZZMI
  gear adopts another portable XXMI folder (the one holding `Resources`), for example
  `~/Games/xxmi`. Missing ZZMI files are added. If XXMI's ZZMI game folder points elsewhere,
  it is corrected after saving `XXMI Launcher Config.json.zenless-backup`. Nothing else in
  an existing configuration is changed. A new configuration also selects ZZMI, uses
  `DIRECT` injection (which works under Wine) and skips XXMI's desktop shortcut.
- With ZZMI enabled, Play runs XXMI in the game's Proton prefix using
  [quick launch](https://github.com/SpectrumQT/XXMI-Launcher/wiki/More-Start-Options)
  (`--nogui --xxmi ZZMI`). If ZZMI is somehow missing, XXMI opens its window instead so it
  can be installed there. XXMI and ZZMI keep updating themselves. **Open mods folder**
  opens `ZZMI/Mods`. XXMI exits right after starting the game, so the launcher waits until
  every program in the prefix has exited (`wineserver -w`) before it leaves "Game
  running". XXMI's author treats Linux as unsupported. ZZZ updates can break mod
  injection until XXMI or ZZMI catch up.
- For ZZMI, the launcher temporarily uses the game's own 64-bit
  `ZenlessZoneZero_Data/Plugins/x86_64/d3dcompiler_47.dll` in the Proton prefix.
  Wine's built-in shader compiler can crash ZZMI at the loading screen. An existing
  native compiler, including one installed by Lutris, is left alone. The launcher
  restores Wine's file after the game exits. If the launcher closes early, the next
  Play checks both files before restoring the backup. No game files are changed.
- Proton builds, XXMI and ZZMI are only installed when you ask: by installing or updating a
  build, or by turning ZZMI on. Only select executables, shortcuts and builds you trust.

- Launcher settings also hold **DirectX 12**, **Launch arguments** and **Environment
  variables**:
  - **DirectX 12** adds Unity's `-force-d3d12`. It is not used while ZZMI is on, because
    ZZMI only works with Direct3D 11.
  - **Launch arguments** are typed as one line. Quote any argument that contains spaces.
    They reach the game as separate arguments without a shell. With ZZMI on, they become
    XXMI's launch options instead.
  - **Environment variables** are added as `NAME=value` and apply to Proton and the game.
- The ZZMI gear has a **Shader cache** switch, on by default. It sets 3dmigoto's
  `cache_shaders` in the `core` values that XXMI re-applies to `d3dx.ini` on every launch.
  Compiled mod shaders are then kept in `ZZMI/ShaderCache`. The installed ZZMI version is
  shown next to the ZZMI switch on the home screen.

Selections are saved immediately in `$XDG_CONFIG_HOME/zenless-launcher/settings.json`
(normally `~/.config/zenless-launcher/settings.json`). XXMI's configuration is updated
before each ZZMI launch and whenever these settings change. It is backed up once before
the first change.

## Launcher updates

The bottom of **Launcher settings** shows the running version. Release builds install
new versions from this repository's [GitHub Releases](https://github.com/Baysul/zenless-launcher/releases).
They check at startup by default. Turn off **Update launcher automatically** to use
**Check now** and **Install** manually. Ordinary Cargo builds have no release key and
never replace themselves.

The launcher asks GitHub for the newest stable release and downloads the signed manifest
for that tag. It checks the Ed25519 signature over the manifest, then verifies the
target, version, byte count and SHA-256 digest of the executable. Prereleases and
drafts are ignored. It stages the executable beside the running one and replaces it
with a single rename. Reopen the launcher to run the new version. The launcher must
belong to your user and be in a writable folder. This is separate from game updates
and leaves the game and settings alone.

### Publishing a release

[The release workflow](.github/workflows/release.yml) builds, signs and publishes a
release whenever a `v*` tag is pushed. It needs the Ed25519 signing key once, as the
repository secret `ZENLESS_SIGNING_KEY`. Generate the key only once, keep a private
backup outside the checkout, and never replace it: released launchers only trust the
key they were built with.

```sh
mkdir -p -m 700 "$HOME/.config/zenless-signing"
openssl genpkey -algorithm Ed25519 -out "$HOME/.config/zenless-signing/release.pem"
gh secret set ZENLESS_SIGNING_KEY < "$HOME/.config/zenless-signing/release.pem"
```

To release, raise the version in [Cargo.toml](Cargo.toml), run `cargo check` to update
[Cargo.lock](Cargo.lock), commit, then tag and push. The tag must match the version.

```sh
git tag v0.2.0
git push origin main v0.2.0
```

The workflow builds against the [updater](https://github.com/Baysul/zenless-updater)
commit named by `UPDATER_REF` in the workflow, so bump it when the launcher needs newer
updater changes. A release's files are the executable, the JSON manifest and its
detached signature. Keep their names unchanged. For a first install, download the
executable to a user-writable location such as `~/.local/bin/zenless-launcher` and
make it executable.

[The packaging script](scripts/package-release.sh) builds and signs the same files
locally into `target/dist/<version>/` without uploading anything. It updates from
`ZENLESS_UPDATE_REPO` (`owner/name`, by default `Baysul/zenless-launcher`).

```sh
./scripts/package-release.sh "$HOME/.config/zenless-signing/release.pem"
```

## Verification

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
(cd ../zenless-updater && cargo test --locked)
./scripts/smoke-x11.sh ./target/release/zenless-launcher
```

The smoke test uses Xvfb, an isolated profile and a nonexistent game path. With
ImageMagick and Tesseract it checks that a keyboard-driven Check renders the local error.

## Artwork

At startup the launcher checks the [Global HoYoPlay feed](https://sg-hyp-api.hoyoverse.com/hyp/hyp-connect/api/getAllGameBasicInfo?launcher_id=VYTpXlbWo8&language=en-us&game_id=U5hbdsT9W7)
for the first Zenless Zone Zero background and its matching video. It reuses unchanged
files in `$XDG_CACHE_HOME/zenless-launcher/artwork` (normally under `~/.cache`). Offline,
it shows the cached art or the bundled poster. Disable **Update splash art** in Launcher
settings to keep the last cached artwork without contacting HoYoPlay.

**Animate splash art** is on by default. Install `ffmpeg` on your PATH for silent WebM
playback. The launcher uses a still when video playback is unavailable and stops the
decoder when Home loses focus, the window is hidden, or you leave Home, including
during play. Turn off animation for a static background without downloading new videos.

The embedded [Sunbringer splash](https://fastcdn.hoyoverse.com/static-resource-v2/2026/11/30/f4d339e8f6fe9f94d123abb5ebef49d1_1654432811875979207.webp)
and [game logo](https://fastcdn.hoyoverse.com/static-resource-v2/2026/08/27/bff581f351afa68d3214ba944a2799fb_7331525214348548003.png)
are HoYoverse assets. They are separate from the MIT-licensed launcher code.
[Lucide icon license](assets/icons/LICENSE-LUCIDE).
