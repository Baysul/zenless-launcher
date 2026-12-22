//! XXMI Launcher (which runs ZZMI) as a portable folder: find one, set one up, and keep
//! its configuration pointed at this launcher's game folder.
//!
//! A portable XXMI folder holds `Resources/Bin/XXMI Launcher.exe`, its configuration file
//! at the top level, and ZZMI with its `Mods` folder under `ZZMI/`. XXMI downloads and
//! updates ZZMI itself; this module only prepares the folder and the settings it reads.
use crate::{catalog, install, proton};
use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

pub const EXE: &str = "Resources/Bin/XXMI Launcher.exe";
pub const CONFIG: &str = "XXMI Launcher Config.json";
const LAUNCHER_REPO: &str = "SpectrumQT/XXMI-Launcher";
const LIBS_REPO: &str = "SpectrumQT/XXMI-Libs-Package";
const ZZMI_REPO: &str = "leotorrez/ZZMI-Package";

pub fn exe(root: &Path) -> PathBuf {
    root.join(EXE)
}

/// Accept the folder itself (which may not exist yet), or, from older settings, the
/// `XXMI Launcher.exe` inside it.
pub fn root_of(path: &Path) -> PathBuf {
    let is_exe = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe || path.is_dir() {
        return path.to_path_buf();
    }
    if path.ends_with(EXE)
        && let Some(root) = path.ancestors().nth(3)
    {
        return root.to_path_buf();
    }
    path.parent()
        .map_or_else(|| path.to_path_buf(), Path::to_path_buf)
}

/// Where automatic setup installs XXMI.
pub fn default_root() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join("zenless-launcher/xxmi"))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// ZZMI has been downloaded into this XXMI folder.
    pub zzmi_installed: bool,
    /// The installed ZZMI version, from XXMI's package record.
    pub version: Option<String>,
    /// Where ZZMI mods go.
    pub mods: PathBuf,
    /// The game folder XXMI is set to, as a Linux path.
    pub game_folder: Option<PathBuf>,
}

/// Check a folder is a usable XXMI install and read what matters about it.
pub fn inspect(root: &Path) -> Result<Status> {
    ensure!(
        exe(root).is_file(),
        "{} has no XXMI Launcher.exe in Resources/Bin. Choose the folder that holds \
         Resources, Locale and the XXMI config.",
        root.display()
    );
    let config = read_config(root).unwrap_or_default();
    let importer = config
        .pointer("/Importers/ZZMI/Importer")
        .cloned()
        .unwrap_or_default();
    let folder = importer
        .get("importer_folder")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty())
        .unwrap_or("ZZMI/");
    let importer_dir = linux_path(folder).map_or_else(|| root.join(folder), PathBuf::from);
    // XXMI reads the installed version from main.ini; its package record can lag behind.
    let version = main_ini_version(&importer_dir).or_else(|| {
        fs::read(root.join("Resources/Packages/ZZMI/Manifest.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|m| m.get("version")?.as_str().map(str::to_owned))
    });
    Ok(Status {
        version,
        zzmi_installed: importer_dir.join("Core").is_dir()
            && importer_dir.join("d3dx.ini").is_file(),
        mods: importer_dir.join("Mods"),
        game_folder: importer
            .get("game_folder")
            .and_then(Value::as_str)
            .and_then(linux_path)
            .map(PathBuf::from),
    })
}

/// ZZMI's own version line, `global $version = 1.53`, read the way XXMI does (1.5.3).
fn main_ini_version(importer_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(importer_dir.join("Core/ZZMI/main.ini")).ok()?;
    let value = text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("global $version")?;
        Some(rest.trim_start().strip_prefix('=')?.trim().to_owned())
    })?;
    let (major, minor) = value.split_once('.').unwrap_or((&value, ""));
    let mut parts = vec![major.to_owned()];
    parts.extend(minor.chars().filter(char::is_ascii_digit).map(String::from));
    Some(parts.join("."))
}

/// `Z:/home/user/Games` or `Z:\home\user\Games` to `/home/user/Games`. Relative paths and
/// other drive letters return `None`.
fn linux_path(windows: &str) -> Option<String> {
    let rest = windows
        .strip_prefix("Z:")
        .or_else(|| windows.strip_prefix("z:"))?;
    let path = rest.replace('\\', "/");
    path.starts_with('/').then_some(path)
}

/// How Wine sees a Linux path (through the `Z:` drive Proton maps to `/`).
pub fn wine_path(path: &Path) -> String {
    format!("Z:{}", path.display())
}

fn read_config(root: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(root.join(CONFIG)).ok()?).ok()
}

/// The object under `key`, created (or replacing a non-object) when missing.
fn object<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let slot = map.entry(key).or_insert_with(|| Value::Object(Map::new()));
    if !slot.is_object() {
        *slot = Value::Object(Map::new());
    }
    match slot {
        Value::Object(inner) => inner,
        _ => unreachable!("replaced with an object above"),
    }
}

/// Launcher choices that XXMI applies when it starts the game.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// 3dmigoto's `cache_shaders`, kept in compiled form in `ZZMI/ShaderCache`.
    pub shader_cache: bool,
    /// Arguments for the game, passed through XXMI's own launch options.
    pub launch_args: Vec<String>,
}

/// Bring XXMI's ZZMI importer in line with this launcher: its game folder, the shader
/// cache and the game's launch options. The shader cache goes into the `core` d3dx.ini
/// values that XXMI re-applies on every launch, so it survives ZZMI updates. A new
/// configuration also selects ZZMI, uses the injection mode that works under Wine and
/// skips XXMI's desktop shortcut. An existing file is backed up once before the first
/// change, and nothing else in it is touched. Returns whether the file changed.
pub fn configure(root: &Path, game: &Path, options: &Options) -> Result<bool> {
    let path = root.join(CONFIG);
    let existing = read_config(root).filter(Value::is_object);
    if fs::metadata(&path).is_ok() && existing.is_none() {
        bail!(
            "{} is not readable. Open XXMI once to repair it.",
            path.display()
        );
    }
    let fresh = existing.is_none();
    let mut config = existing.clone().unwrap_or_else(|| json!({}));
    let Some(top) = config.as_object_mut() else {
        bail!("{} is not a JSON object.", path.display());
    };
    let current = top
        .get("Importers")
        .and_then(|v| v.pointer("/ZZMI/Importer/game_folder"))
        .and_then(Value::as_str)
        .and_then(linux_path)
        .map(PathBuf::from);
    let importer = object(object(object(top, "Importers"), "ZZMI"), "Importer");
    // Equivalent spellings of the same folder are left as they are.
    if current.as_deref().map(proton::resolved) != Some(proton::resolved(game)) {
        importer.insert("game_folder".into(), wine_path(game).into());
    }
    let core = object(object(importer, "d3dx_ini"), "core");
    if core.is_empty() {
        // XXMI's own default for this group, which a custom value would otherwise replace.
        core.insert("Loader".into(), json!({"loader": "XXMI Launcher.exe"}));
    }
    object(core, "Rendering").insert(
        "cache_shaders".into(),
        u8::from(options.shader_cache).into(),
    );
    let launch_options = join_args(&options.launch_args);
    importer.insert(
        "use_launch_options".into(),
        (!launch_options.is_empty()).into(),
    );
    importer.insert("launch_options".into(), launch_options.into());
    if fresh {
        importer.insert("xxmi_dll_inject_mode".into(), "DIRECT".into());
        importer.insert("shortcut_deployed".into(), true.into());
        let launcher = object(top, "Launcher");
        launcher.insert("active_importer".into(), "ZZMI".into());
        launcher.insert("enabled_importers".into(), json!(["ZZMI"]));
    } else if existing.as_ref() == Some(&config) {
        return Ok(false);
    } else {
        let backup = root.join(format!("{CONFIG}.zenless-backup"));
        if !backup.exists() {
            fs::copy(&path, &backup).context("Cannot back up the XXMI configuration")?;
        }
    }
    let tmp = root.join(format!(".{CONFIG}.{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(&config)?)?;
    fs::rename(&tmp, &path).context("Cannot save the XXMI configuration")?;
    Ok(true)
}

/// Arguments as one command line, quoting any that contain spaces or quotes.
pub fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.is_empty() || arg.contains(|c: char| c.is_whitespace() || "\"'\\".contains(c)) {
                format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split a command line typed by the user, honouring single and double quotes and
/// backslash escapes. Fails on an unfinished quote.
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => current.push(c),
                        None => return Err("A single quote is not closed.".into()),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c) => current.push(c),
                            None => return Err("The line ends with a backslash.".into()),
                        },
                        Some(c) => current.push(c),
                        None => return Err("A double quote is not closed.".into()),
                    }
                }
            }
            '\\' => {
                started = true;
                match chars.next() {
                    Some(c) => current.push(c),
                    None => return Err("The line ends with a backslash.".into()),
                }
            }
            c => {
                started = true;
                current.push(c);
            }
        }
    }
    if started {
        args.push(current);
    }
    Ok(args)
}

/// XXMI installs found in the usual places, most likely first.
pub fn find_existing(prefix: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(root) = default_root() {
        candidates.push(root);
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from)
        && let Ok(entries) = fs::read_dir(home.join("Games"))
    {
        let mut games: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().to_lowercase().contains("xxmi"))
            })
            .collect();
        games.sort();
        candidates.extend(games);
    }
    if let Some(prefix) = prefix {
        // Where the XXMI installer puts it inside a Proton prefix.
        candidates.push(prefix.join("pfx/drive_c/users/steamuser/AppData/Roaming/XXMI Launcher"));
    }
    let mut seen = std::collections::HashSet::new();
    candidates
        .into_iter()
        .filter(|root| exe(root).is_file())
        .filter(|root| seen.insert(proton::resolved(root)))
        .collect()
}

#[derive(Clone, Deserialize)]
pub(crate) struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    assets: Vec<GhAsset>,
}

impl GhRelease {
    pub(crate) fn asset(&self, matches: impl Fn(&str) -> bool) -> Result<catalog::Asset> {
        let found = self
            .assets
            .iter()
            .find(|a| matches(&a.name))
            .with_context(|| format!("Release {} is missing a download", self.tag_name))?;
        ensure!(
            found.digest.is_some(),
            "GitHub lists no checksum for {}, so it was not downloaded.",
            found.name
        );
        Ok(catalog::Asset::direct(
            found.name.clone(),
            found.browser_download_url.clone(),
            found.size,
            found.digest.clone(),
        ))
    }

    /// The package signature published under `## Signature` in the release notes.
    fn signature(&self) -> Option<String> {
        let body = self.body.as_deref()?;
        let mut lines = body.lines().map(str::trim);
        lines.find(|l| *l == "## Signature")?;
        // The signature may sit in a code block or a list item.
        lines
            .map(|l| {
                l.trim_matches('`')
                    .trim_start_matches(['-', '*', ' '])
                    .trim()
            })
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
    }
}

/// Matches release assets like `<prefix>v1.2.3.zip`.
fn zip_named(prefix: &'static str) -> impl Fn(&str) -> bool {
    move |name| name.starts_with(prefix) && name.to_ascii_lowercase().ends_with(".zip")
}

pub(crate) fn latest(repo: &str) -> Result<GhRelease> {
    catalog::client(Duration::from_secs(30))?
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .with_context(|| format!("Cannot reach GitHub for {repo}"))?
        .json()
        .with_context(|| format!("GitHub sent an unexpected release for {repo}"))
}

/// Unzip `archive` into `into`; when everything sits in one folder, return that folder.
fn unzip_contents(archive: &Path, into: &Path, progress: &install::Progress) -> Result<PathBuf> {
    unzip(archive, into, progress)?;
    let mut entries = fs::read_dir(into)?.flatten().map(|e| e.path());
    match (entries.next(), entries.next()) {
        (Some(only), None) if only.is_dir() => Ok(only),
        _ => Ok(into.to_path_buf()),
    }
}

/// Move every entry of `from` into `to`, refusing to overwrite.
fn move_contents(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)?.flatten() {
        let target = to.join(entry.file_name());
        ensure!(!target.exists(), "{} already exists.", target.display());
        fs::rename(entry.path(), &target)
            .with_context(|| format!("Cannot create {}", target.display()))?;
    }
    Ok(())
}

/// Install ZZMI into an XXMI folder the way XXMI's own Install button does, from the same
/// official releases: the XXMI libraries with their signed manifest, and the ZZMI package.
/// XXMI checks the library signatures itself and copies `d3d11.dll` into `ZZMI/` at launch.
pub fn install_zzmi(root: &Path, progress: &install::Progress) -> Result<String> {
    let packages = root.join("Resources/Packages");
    let libs_dir = packages.join("XXMI");
    if !libs_dir.join("d3d11.dll").is_file() {
        let release = latest(LIBS_REPO)?;
        let archive = release.asset(zip_named("XXMI-PACKAGE-"))?;
        let manifest = release.asset(|n| n == "Manifest.json")?;
        let staging = install::download_to(&archive, root, progress)?;
        let unpacked = unzip_contents(
            &staging.path().join("archive"),
            &staging.path().join("unpacked"),
            progress,
        )?;
        ensure!(
            unpacked.join("d3d11.dll").is_file(),
            "The XXMI libraries download does not contain d3d11.dll."
        );
        let signed = install::download_to(&manifest, root, progress)?;
        fs::rename(
            signed.path().join("archive"),
            unpacked.join("Manifest.json"),
        )?;
        if libs_dir.exists() {
            fs::remove_dir_all(&libs_dir)?;
        }
        fs::create_dir_all(&packages)?;
        fs::rename(&unpacked, &libs_dir)?;
    }
    let importer = root.join("ZZMI");
    if importer.join("Core").is_dir() {
        return Ok("installed".into());
    }
    let release = latest(ZZMI_REPO)?;
    let archive = release.asset(zip_named("ZZMI-PACKAGE-"))?;
    let staging = install::download_to(&archive, root, progress)?;
    let unpacked = unzip_contents(
        &staging.path().join("archive"),
        &staging.path().join("unpacked"),
        progress,
    )?;
    ensure!(
        unpacked.join("Core").is_dir() && unpacked.join("d3dx.ini").is_file(),
        "The ZZMI download does not look like a ZZMI package."
    );
    move_contents(&unpacked, &importer)?;
    fs::create_dir_all(importer.join("Mods"))?;
    let version = release.tag_name.trim_start_matches('v').to_owned();
    // The record XXMI writes after installing, so the folder matches an official install.
    if let Some(signature) = release.signature() {
        let record = json!({"version": version, "signatures": {archive.name.clone(): signature}});
        fs::create_dir_all(packages.join("ZZMI"))?;
        fs::write(
            packages.join("ZZMI/Manifest.json"),
            serde_json::to_vec_pretty(&record)?,
        )?;
    }
    Ok(version)
}

/// Make `root` ready to play: install XXMI if missing, install ZZMI into it, and point it
/// at `game`. Returns a short summary for the user.
pub fn setup(
    root: &Path,
    game: &Path,
    options: &Options,
    progress: &install::Progress,
) -> Result<String> {
    let mut done = Vec::new();
    if !exe(root).is_file() {
        let version = install_portable(root, progress)?;
        done.push(format!("XXMI Launcher {version}"));
    }
    if !inspect(root)?.zzmi_installed {
        let version = install_zzmi(root, progress)?;
        done.push(format!("ZZMI {version}"));
    }
    configure(root, game, options)?;
    Ok(if done.is_empty() {
        "ZZMI is ready.".into()
    } else {
        format!("Installed {}. ZZMI is ready.", done.join(" and "))
    })
}

#[derive(Clone, Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// Download the latest portable XXMI release (verified against GitHub's SHA-256 digest)
/// and unpack it into `root`, which must not exist yet or be empty. Returns the version.
pub fn install_portable(root: &Path, progress: &install::Progress) -> Result<String> {
    if root.exists() {
        ensure!(
            fs::read_dir(root)?.next().is_none(),
            "{} already exists and is not empty.",
            root.display()
        );
    }
    let release = latest(LAUNCHER_REPO)?;
    let asset = release.asset(zip_named("XXMI-Launcher-Portable-"))?;
    let parent = root.parent().context("Invalid XXMI folder")?;
    let staged = install::download_to(&asset, parent, progress)?;
    let unpacked = staged.path().join("unpacked");
    unzip(&staged.path().join("archive"), &unpacked, progress)?;
    ensure!(
        exe(&unpacked).is_file(),
        "The XXMI download does not contain {EXE}."
    );
    if root.exists() {
        fs::remove_dir(root)?;
    }
    fs::rename(&unpacked, root).with_context(|| format!("Cannot create {}", root.display()))?;
    Ok(release.tag_name)
}

/// Unpack a zip without letting any entry escape `into`.
pub(crate) fn unzip(archive: &Path, into: &Path, progress: &install::Progress) -> Result<()> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).context("The zip is damaged")?;
    progress.extracting(zip.len() as u64);
    fs::create_dir_all(into)?;
    for index in 0..zip.len() {
        progress.check()?;
        let mut entry = zip.by_index(index)?;
        let relative = entry
            .enclosed_name()
            .with_context(|| format!("The zip contains an unsafe path: {}", entry.name()))?;
        let path = into.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&path)?;
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = fs::File::create_new(&path)
                .with_context(|| format!("Cannot write {}", path.display()))?;
            io::copy(&mut entry, &mut out)?;
        }
        progress.step();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zenless xxmi {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn paths_convert_between_wine_and_linux() {
        assert_eq!(
            linux_path("Z:/home/u/Games/Zenless").as_deref(),
            Some("/home/u/Games/Zenless")
        );
        assert_eq!(linux_path(r"Z:\home\u\x").as_deref(), Some("/home/u/x"));
        assert_eq!(linux_path("C:/Games"), None);
        assert_eq!(wine_path(Path::new("/home/u/Game")), "Z:/home/u/Game");
        let root = Path::new("/x/xxmi");
        assert_eq!(root_of(&root.join(EXE)), root);
        // A folder that automatic setup has not created yet is still the folder.
        assert_eq!(
            root_of(Path::new("/nowhere/xxmi")),
            Path::new("/nowhere/xxmi")
        );
        assert_eq!(
            root_of(Path::new("/old/XXMI Launcher.exe")),
            Path::new("/old")
        );
    }

    #[test]
    fn existing_configs_only_get_their_game_folder_fixed() {
        let root = scratch("config");
        let game = scratch("game");
        fs::create_dir_all(root.join("Resources/Bin")).unwrap();
        fs::write(exe(&root), b"").unwrap();
        // Fresh: everything ZZMI needs is set.
        assert!(configure(&root, &game, &Options::default()).unwrap());
        let fresh = read_config(&root).unwrap();
        assert_eq!(fresh["Launcher"]["active_importer"], "ZZMI");
        assert_eq!(
            fresh["Importers"]["ZZMI"]["Importer"]["xxmi_dll_inject_mode"],
            "DIRECT"
        );
        assert_eq!(
            inspect(&root).unwrap().game_folder.as_deref(),
            Some(game.as_path())
        );
        assert!(
            !configure(&root, &game, &Options::default()).unwrap(),
            "already correct"
        );

        // Existing: user choices stay, only the game folder moves, and a backup is kept.
        let user = json!({
            "Launcher": {"active_importer": "WWMI", "auto_update": false},
            "Importers": {"ZZMI": {"Importer": {"game_folder": "Z:/old", "xxmi_dll_inject_mode": "HOOK"}}}
        });
        fs::write(root.join(CONFIG), serde_json::to_vec(&user).unwrap()).unwrap();
        assert!(configure(&root, &game, &Options::default()).unwrap());
        let changed = read_config(&root).unwrap();
        assert_eq!(changed["Launcher"]["active_importer"], "WWMI");
        assert_eq!(
            changed["Importers"]["ZZMI"]["Importer"]["xxmi_dll_inject_mode"],
            "HOOK"
        );
        assert_eq!(
            changed["Importers"]["ZZMI"]["Importer"]["game_folder"],
            wine_path(&game)
        );
        assert!(root.join(format!("{CONFIG}.zenless-backup")).is_file());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(game).unwrap();
    }

    #[test]
    fn package_signatures_come_from_release_notes() {
        let release = GhRelease {
            tag_name: "v1.5.3".into(),
            body: Some(
                "## Adjustments\n- fixes\n\n## Signature\n```\nMGQCMBqG+abc==\n```\n".into(),
            ),
            assets: Vec::new(),
        };
        assert_eq!(release.signature().as_deref(), Some("MGQCMBqG+abc=="));
        let listed = GhRelease {
            body: Some("## Signature\n- MGQCMBqG+abc==\n".into()),
            ..release.clone()
        };
        assert_eq!(listed.signature().as_deref(), Some("MGQCMBqG+abc=="));
        let extra_only = GhRelease {
            body: Some("## Signature Extra\nabc".into()),
            ..release
        };
        assert_eq!(extra_only.signature(), None);
    }

    #[test]
    fn zip_entries_cannot_escape() {
        let dir = scratch("zip");
        let archive = dir.join("a.zip");
        let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("Resources/Bin/XXMI Launcher.exe", options)
            .unwrap();
        zip.write_all(b"MZ").unwrap();
        zip.start_file("../escape.txt", options).unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
        let progress = install::Progress::default();
        let err = unzip(&archive, &dir.join("out"), &progress).unwrap_err();
        assert!(err.to_string().contains("unsafe"), "{err}");
        assert!(!dir.join("escape.txt").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
