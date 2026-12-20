//! Install, update and remove Proton builds in a Steam `compatibilitytools.d`.
//!
//! Every change goes through a hidden staging folder next to the target, so Steam and the
//! launcher never see a partial build, and the final step is a rename on one filesystem.
use crate::catalog::{self, Asset, Installed, Manager, Mode, Release, Source};
use crate::proton;
use anyhow::{Context as _, Result, bail, ensure};
use sha2::Digest as _;
use std::{
    fs,
    io::{self, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    time::Duration,
};

const STAGING_PREFIX: &str = ".zenless-install-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    Downloading = 0,
    Verifying = 1,
    Extracting = 2,
    Checking = 3,
    /// Moving files into place or deleting the old build.
    Finishing = 4,
}

/// Shared between the worker and the UI.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    stage: AtomicU8,
    cancel: AtomicBool,
}

impl Progress {
    pub fn stage(&self) -> Stage {
        match self.stage.load(Ordering::Relaxed) {
            0 => Stage::Downloading,
            1 => Stage::Verifying,
            2 => Stage::Extracting,
            3 => Stage::Checking,
            _ => Stage::Finishing,
        }
    }
    fn set_stage(&self, stage: Stage, total: u64) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
        self.stage.store(stage as u8, Ordering::Relaxed);
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Ordering::Relaxed), "Cancelled.");
        Ok(())
    }
    /// Unpacking `total` items, counted with [`Progress::step`].
    pub(crate) fn extracting(&self, total: u64) {
        self.set_stage(Stage::Extracting, total);
    }
    pub(crate) fn step(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }
}

/// A hidden folder that is deleted, with everything moved into it, on every exit path.
pub struct Staging(PathBuf);

impl Staging {
    fn new(tools_dir: &Path) -> Result<Self> {
        fs::create_dir_all(tools_dir)
            .with_context(|| format!("Cannot create {}", tools_dir.display()))?;
        remove_abandoned_staging(tools_dir);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        // Hidden, so neither Steam nor discovery treats a partial install as a tool.
        let dir = tools_dir.join(format!("{STAGING_PREFIX}{}-{nanos}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Staging {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Download and verify `asset` into a new staging folder inside `parent`, as `archive`.
pub fn download_to(asset: &Asset, parent: &Path, progress: &Progress) -> Result<Staging> {
    let staging = Staging::new(parent)?;
    download(asset, &staging.0.join("archive"), progress)?;
    Ok(staging)
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Download, verify, unpack and validate a build inside `staging`. Returns the staged folder.
fn fetch(asset: &Asset, staging: &Staging, progress: &Progress) -> Result<PathBuf> {
    let archive = staging.0.join("archive");
    download(asset, &archive, progress)?;
    let unpacked = staging.0.join("unpacked");
    let top = extract(&archive, &asset.name, &unpacked, progress)?;
    fs::remove_file(&archive)?;
    progress.set_stage(Stage::Checking, 0);
    let staged = unpacked.join(&top);
    if let Err(problem) = proton::check(&staged, &top) {
        bail!("The downloaded build cannot be used. {problem}");
    }
    Ok(staged)
}

fn write_metadata(dir: &Path, record: &Installed) -> Result<()> {
    fs::write(
        dir.join(catalog::METADATA),
        serde_json::to_vec_pretty(record)?,
    )?;
    Ok(())
}

/// Download, verify, unpack and validate a build, then move it into `tools_dir`.
/// Returns the installed tool folder. Nothing is left behind on failure or cancellation.
pub fn install(
    provider: &catalog::Provider,
    release: &Release,
    asset: &Asset,
    tools_dir: &Path,
    progress: &Progress,
) -> Result<PathBuf> {
    ensure!(
        !tools_dir.join(asset.folder()).exists(),
        "{} is already installed.",
        asset.folder()
    );
    let staging = Staging::new(tools_dir)?;
    let staged = fetch(asset, &staging, progress)?;
    write_metadata(
        &staged,
        &Installed {
            provider: provider.id.into(),
            tag: release.tag.clone(),
            asset: asset.name.clone(),
            latest: false,
        },
    )?;
    progress.set_stage(Stage::Finishing, 0);
    let top = staged.file_name().context("Unnamed build")?;
    let target = tools_dir.join(top);
    ensure!(
        !target.exists(),
        "{} is already installed.",
        target.display()
    );
    fs::rename(&staged, &target)
        .with_context(|| format!("Cannot move the build into {}", tools_dir.display()))?;
    Ok(target)
}

pub struct Updated {
    /// Where the updated build now lives.
    pub dir: PathBuf,
    /// For a versioned build: whether the previous release's folder was deleted.
    pub removed_old: bool,
}

/// Update a build to `release`. A "Latest" folder is replaced in place, keeping Steam's
/// name for it. A versioned build gets the new release beside it; the old folder is then
/// deleted unless `keep_old` (for example because Steam games still use it).
pub fn update(
    dir: &Path,
    source: &Source,
    release: &Release,
    keep_old: bool,
    progress: &Progress,
) -> Result<Updated> {
    let tools_dir = dir.parent().context("The build has no parent folder")?;
    let asset = release.asset_for(source.level);
    if source.mode == Mode::Versioned {
        let target = tools_dir.join(asset.folder());
        let new_dir = if target.exists() {
            target
        } else {
            install(source.provider(), release, asset, tools_dir, progress)?
        };
        if keep_old || new_dir == dir || !proton::removable(dir) {
            return Ok(Updated {
                dir: new_dir,
                removed_old: false,
            });
        }
        remove(dir, progress)?;
        return Ok(Updated {
            dir: new_dir,
            removed_old: true,
        });
    }
    let staging = Staging::new(tools_dir)?;
    let staged = fetch(asset, &staging, progress)?;
    // Keep Steam's internal name and display name, so per-game choices keep working.
    let manifest = dir.join("compatibilitytool.vdf");
    if manifest.is_file() {
        fs::copy(&manifest, staged.join("compatibilitytool.vdf"))?;
    }
    if source.manager == Manager::ProtonPlus {
        sync_protonplus(dir, &staged, release)?;
    } else {
        write_metadata(
            &staged,
            &Installed {
                provider: source.provider().id.into(),
                tag: release.tag.clone(),
                asset: asset.name.clone(),
                latest: true,
            },
        )?;
    }
    progress.set_stage(Stage::Finishing, 0);
    replace(dir, &staged, &staging)?;
    Ok(Updated {
        dir: dir.to_path_buf(),
        removed_old: true,
    })
}

/// Carry `ProtonPlus`'s record over with the new release, so it agrees on what is installed.
fn sync_protonplus(old: &Path, staged: &Path, release: &Release) -> Result<()> {
    let path = old.join(catalog::PROTONPLUS_METADATA);
    let mut meta: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)
        .context("Cannot read ProtonPlus's install record")?;
    if let Some(map) = meta.as_object_mut() {
        map.insert("tag".into(), release.tag.clone().into());
        if release.id != 0 {
            map.insert("release_id".into(), release.id.to_string().into());
        }
    }
    fs::write(
        staged.join(catalog::PROTONPLUS_METADATA),
        serde_json::to_vec(&meta)?,
    )?;
    Ok(())
}

/// Swap `staged` into `dir`'s place. The previous build ends up in the staging folder.
fn replace(dir: &Path, staged: &Path, staging: &Staging) -> Result<()> {
    let previous = staging.0.join("previous");
    fs::rename(dir, &previous).with_context(|| format!("Cannot move {}", dir.display()))?;
    if let Err(err) = fs::rename(staged, dir) {
        let _ = fs::rename(&previous, dir);
        return Err(err).with_context(|| format!("Cannot replace {}", dir.display()));
    }
    Ok(())
}

/// Delete a user-installed build. Refuses anything that is not a real folder directly
/// inside one of Steam's user `compatibilitytools.d` folders.
pub fn remove(dir: &Path, progress: &Progress) -> Result<()> {
    ensure!(
        proton::removable(dir),
        "Only builds in Steam's compatibilitytools.d can be removed here."
    );
    progress.set_stage(Stage::Finishing, 0);
    let staging = Staging::new(dir.parent().context("The build has no parent folder")?)?;
    // One rename makes the build disappear for Steam at once; deletion follows on drop.
    fs::rename(dir, staging.0.join("removed"))
        .with_context(|| format!("Cannot remove {}", dir.display()))?;
    drop(staging);
    Ok(())
}

/// A launcher that exited mid-install leaves its staging folder; its process is gone.
fn remove_abandoned_staging(tools_dir: &Path) {
    let Ok(entries) = fs::read_dir(tools_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(STAGING_PREFIX)) else {
            continue;
        };
        let owner = rest.split('-').next().and_then(|p| p.parse::<u32>().ok());
        if owner.is_some_and(|pid| {
            pid != std::process::id() && !Path::new(&format!("/proc/{pid}")).exists()
        }) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

enum Expected {
    Sha256(String),
    Sha512(String),
}

fn expected_checksum(asset: &Asset) -> Result<Option<Expected>> {
    let parse = |text: &str| -> Option<Expected> {
        let hex = text.split_whitespace().next()?.to_lowercase();
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            64 => Some(Expected::Sha256(hex)),
            128 => Some(Expected::Sha512(hex)),
            _ => None,
        }
    };
    if let Some(digest) = &asset.digest {
        let (kind, hex) = digest.split_once(':').unwrap_or(("", digest));
        let expected = parse(hex).filter(|e| match e {
            Expected::Sha256(_) => kind == "sha256",
            Expected::Sha512(_) => kind == "sha512",
        });
        return expected
            .map(Some)
            .context("GitHub published an unreadable checksum");
    }
    let Some(url) = &asset.checksum_url else {
        return Ok(None);
    };
    let text = catalog::client(Duration::from_secs(30))?
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .context("Cannot download the checksum")?
        .text()?;
    parse(&text)
        .map(Some)
        .context("The published checksum file is unreadable")
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn download(asset: &Asset, path: &Path, progress: &Progress) -> Result<()> {
    let expected = expected_checksum(asset)?;
    progress.set_stage(Stage::Downloading, asset.size);
    // A per-read timeout, so slow but steady downloads are never cut off.
    let mut response = catalog::client(Duration::from_secs(60))?
        .get(&asset.url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .context("Cannot start the download")?;
    if let Some(length) = response.content_length() {
        progress.total.store(length, Ordering::Relaxed);
    }
    let mut file = fs::File::create_new(path)?;
    let mut sha256 = sha2::Sha256::new();
    let mut sha512 = sha2::Sha512::new();
    let mut buf = vec![0; 256 * 1024];
    let mut written = 0u64;
    loop {
        progress.check()?;
        let n = response.read(&mut buf).context("Download interrupted")?;
        if n == 0 {
            break;
        }
        match expected {
            Some(Expected::Sha256(_)) => sha256.update(&buf[..n]),
            Some(Expected::Sha512(_)) => sha512.update(&buf[..n]),
            None => {}
        }
        file.write_all(&buf[..n])?;
        written += n as u64;
        progress.done.store(written, Ordering::Relaxed);
    }
    file.flush()?;
    progress.set_stage(Stage::Verifying, 0);
    let total = progress.total.load(Ordering::Relaxed);
    ensure!(
        total == 0 || written == total,
        "Download ended early ({written} of {total} bytes)."
    );
    let actual = match &expected {
        Some(Expected::Sha256(_)) => Some(hex(&sha256.finalize())),
        Some(Expected::Sha512(_)) => Some(hex(&sha512.finalize())),
        None => None,
    };
    if let (Some(Expected::Sha256(want) | Expected::Sha512(want)), Some(actual)) =
        (&expected, actual)
    {
        ensure!(
            *want == actual,
            "The download does not match its published checksum and was discarded."
        );
    }
    Ok(())
}

struct Counting<'a, R> {
    inner: R,
    progress: &'a Progress,
}
impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.progress.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Unpack an archive holding exactly one top-level folder. Returns that folder's name.
fn extract(archive: &Path, name: &str, into: &Path, progress: &Progress) -> Result<String> {
    let file = fs::File::open(archive)?;
    progress.set_stage(Stage::Extracting, file.metadata()?.len());
    let input = Counting {
        inner: BufReader::with_capacity(1 << 20, file),
        progress,
    };
    let lower = name.to_ascii_lowercase();
    let decoder: Box<dyn Read> = if [".tar.gz", ".tgz"].iter().any(|e| lower.ends_with(e)) {
        Box::new(flate2::read::MultiGzDecoder::new(input))
    } else if [".tar.xz", ".txz"].iter().any(|e| lower.ends_with(e)) {
        Box::new(xz2::read::XzDecoder::new_multi_decoder(input))
    } else {
        bail!("Unsupported archive format: {name}");
    };
    let mut tar = tar::Archive::new(decoder);
    tar.set_preserve_mtime(true);
    tar.set_unpack_xattrs(false);
    tar.set_overwrite(false);
    fs::create_dir(into)?;
    let mut top: Option<String> = None;
    for entry in tar.entries().context("Cannot read the archive")? {
        progress.check()?;
        let mut entry = entry.context("The archive is damaged")?;
        let kind = entry.header().entry_type();
        if kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let mut parts = path.components().filter(|c| *c != Component::CurDir);
        let Some(first) = parts.next() else {
            continue; // the "./" entry itself
        };
        let Component::Normal(first) = first else {
            bail!("The archive contains an unsafe path: {}", path.display());
        };
        let first = first
            .to_str()
            .filter(|f| !f.starts_with('.'))
            .context("The archive has an unexpected folder name")?;
        match &top {
            None => top = Some(first.to_owned()),
            Some(existing) if existing == first => {}
            Some(_) => bail!("The archive has more than one top-level folder."),
        }
        let inside = entry
            .unpack_in(into)
            .with_context(|| format!("Cannot unpack {}", path.display()))?;
        ensure!(
            inside,
            "The archive contains an unsafe path: {}",
            path.display()
        );
    }
    top.context("The archive is empty.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(gz);
        for (path, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_entry_type(tar::EntryType::Regular);
            // Bypass the builder's own path checks to model hostile archives.
            let name = &mut header.as_old_mut().name;
            name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("zenless install {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn extracts_one_folder_and_rejects_escapes() {
        let dir = scratch("extract");
        let good = dir.join("good.tar.gz");
        fs::write(
            &good,
            tar_gz(&[
                ("./Tool-1/proton", b"#!/bin/sh\n"),
                ("./Tool-1/version", b"1 t\n"),
            ]),
        )
        .unwrap();
        let progress = Progress::default();
        let top = extract(&good, "good.tar.gz", &dir.join("out"), &progress).unwrap();
        assert_eq!(top, "Tool-1");
        assert!(dir.join("out/Tool-1/proton").is_file());

        let two = dir.join("two.tar.gz");
        fs::write(&two, tar_gz(&[("a/x", b""), ("b/y", b"")])).unwrap();
        let err = extract(&two, "two.tar.gz", &dir.join("out2"), &progress).unwrap_err();
        assert!(err.to_string().contains("more than one"), "{err}");

        let evil = dir.join("evil.tar.gz");
        fs::write(&evil, tar_gz(&[("../escape", b"")])).unwrap();
        assert!(extract(&evil, "evil.tar.gz", &dir.join("out3"), &progress).is_err());
        assert!(!dir.join("escape").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn checksums_are_read_from_github_digests() {
        let mut asset = Asset {
            name: "t.tar.gz".into(),
            url: String::new(),
            size: 0,
            digest: Some(format!("sha256:{}", "AB".repeat(32))),
            checksum_url: None,
            level: None,
        };
        assert!(matches!(
            expected_checksum(&asset).unwrap(),
            Some(Expected::Sha256(h)) if h == "ab".repeat(32)
        ));
        asset.digest = Some("md5:abcd".into());
        assert!(expected_checksum(&asset).is_err());
        assert_eq!(hex(&[0, 15, 255]), "000fff");
    }

    #[test]
    fn replacing_in_place_swaps_atomically_and_cleans_up() {
        let tools = scratch("replace");
        let dir = tools.join("Proton-GE Latest");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("version"), "1 old\n").unwrap();
        let staging = Staging::new(&tools).unwrap();
        let staged = staging.0.join("unpacked/GE-Proton11-20");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("version"), "2 new\n").unwrap();
        replace(&dir, &staged, &staging).unwrap();
        drop(staging);
        assert_eq!(fs::read_to_string(dir.join("version")).unwrap(), "2 new\n");
        let names: Vec<_> = fs::read_dir(&tools)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["Proton-GE Latest"]);
        fs::remove_dir_all(tools).unwrap();
    }

    #[test]
    fn protonplus_records_follow_the_update() {
        let tools = scratch("protonplus");
        let (old, new) = (tools.join("old"), tools.join("new"));
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(
            old.join(catalog::PROTONPLUS_METADATA),
            r#"{"tag":"GE-Proton11-19","release_id":"1","install_mode":"latest"}"#,
        )
        .unwrap();
        let asset = Asset {
            name: "GE-Proton11-20-x86_64.tar.gz".into(),
            url: String::new(),
            size: 0,
            digest: None,
            checksum_url: None,
            level: None,
        };
        let release = Release {
            id: 42,
            tag: "GE-Proton11-20".into(),
            note: None,
            date: String::new(),
            published: 0,
            assets: vec![asset.clone()],
            asset,
        };
        sync_protonplus(&old, &new, &release).unwrap();
        let meta: serde_json::Value =
            serde_json::from_slice(&fs::read(new.join(catalog::PROTONPLUS_METADATA)).unwrap())
                .unwrap();
        assert_eq!(meta["tag"], "GE-Proton11-20");
        assert_eq!(meta["release_id"], "42");
        assert_eq!(meta["install_mode"], "latest");
        fs::remove_dir_all(tools).unwrap();
    }
}
