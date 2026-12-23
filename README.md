# Zenless Launcher

An unofficial Linux launcher for Zenless Zone Zero (Global).

- Install the game, or use a copy you already have
- Play it through Proton, and install or update Proton builds
- Update the game, check and repair its files in one step, and add voice packs
- Use mods with ZZMI, which is set up for you

## Install

Download the `zenless-launcher-…-x86_64-unknown-linux-gnu` file from the [latest release](https://github.com/Baysul/zenless-launcher/releases/latest), then make it executable and run it:

```sh
chmod +x zenless-launcher-*-linux-gnu
./zenless-launcher-*-linux-gnu
```

It adds itself to your applications menu and keeps itself up to date.

The game runs through [umu](https://github.com/Open-Wine-Components/umu-launcher), as in Lutris. The launcher downloads umu if you don't have it. The first time you play, umu may also download the Steam runtime (about 175 MB).

For animated backgrounds, install `ffmpeg`.

## Get the game

Press **Install** on the home screen, then choose a folder and the voice languages you want. You need about 76 GB of free space. You can pause the download, or stop it and continue later.

If you already have the game, choose its folder in the launcher settings instead. The launcher finds it by itself in `~/Games/Zenless`.

## Mods

Turn on **ZZMI** on the home screen, then put your mods in the folder that **Open mods folder** opens in the ZZMI settings. Mods are unofficial, so use them at your own risk.

## Build from source

You need [Rust](https://rustup.rs) and the [GPUI Linux dependencies](https://gpui.rs/docs/). The [updater](https://github.com/Baysul/zenless-updater) must sit next to this repository:

```sh
git clone https://github.com/Baysul/zenless-updater
git clone https://github.com/Baysul/zenless-launcher
cd zenless-launcher
cargo run --release
```

To publish a release, raise the version in `Cargo.toml` and push a matching tag, such as `v0.2.0`. Setup notes are in the [release workflow](.github/workflows/release.yml).

## License

The code is MIT licensed. The game's artwork and logo belong to HoYoverse, and the icons come from [Lucide](assets/icons/LICENSE-LUCIDE).
