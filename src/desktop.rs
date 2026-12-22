//! The launcher's icon and applications-menu entry. Wayland compositors find a window's
//! icon through the desktop entry named after its app ID, so portable copies install one
//! for the current user and keep it pointing at wherever the launcher now lives.
use anyhow::{Context as _, Result, ensure};
use std::{
    env, fs,
    io::Write as _,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const APP_ID: &str = "zenless-launcher";
/// Marks entries this launcher wrote, so one made by a package or by hand is left alone.
const MANAGED: &str = "X-Zenless-Launcher-Managed=true";
const SVG: &[u8] = include_bytes!("../assets/icon/zenless-launcher.svg");
const PNGS: [(u32, &[u8]); 7] = [
    (16, include_bytes!("../assets/icon/zenless-launcher-16.png")),
    (32, include_bytes!("../assets/icon/zenless-launcher-32.png")),
    (48, include_bytes!("../assets/icon/zenless-launcher-48.png")),
    (64, include_bytes!("../assets/icon/zenless-launcher-64.png")),
    (
        128,
        include_bytes!("../assets/icon/zenless-launcher-128.png"),
    ),
    (
        256,
        include_bytes!("../assets/icon/zenless-launcher-256.png"),
    ),
    (
        512,
        include_bytes!("../assets/icon/zenless-launcher-512.png"),
    ),
];

/// The window icon. Only X11 uses it; Wayland goes through the desktop entry.
pub fn window_icon() -> Option<Arc<image::RgbaImage>> {
    let (_, png) = PNGS.iter().find(|(size, _)| *size == 128)?;
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()
        .map(|icon| Arc::new(icon.into_rgba8()))
}

/// Install or refresh the icon and the applications-menu entry for this user.
/// Returns whether anything changed. Does nothing for builds run from a Cargo target
/// folder, for launchers owned by someone else (such as a system package), or when the
/// user's entry was not written by this launcher.
pub fn register() -> Result<bool> {
    let exe = env::current_exe()?;
    if !portable(&exe)? {
        return Ok(false);
    }
    let data = data_home()?;
    let entry = data.join("applications").join(format!("{APP_ID}.desktop"));
    match fs::read_to_string(&entry) {
        Ok(existing) if !existing.lines().any(|line| line.trim() == MANAGED) => {
            return Ok(false);
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let icons = data.join("icons").join("hicolor");
    let mut changed = write_if_changed(
        &icons.join("scalable/apps").join(format!("{APP_ID}.svg")),
        SVG,
    )?;
    for (size, png) in PNGS {
        changed |= write_if_changed(
            &icons
                .join(format!("{size}x{size}"))
                .join("apps")
                .join(format!("{APP_ID}.png")),
            png,
        )?;
    }
    changed |= write_if_changed(&entry, desktop_entry(&exe)?.as_bytes())?;
    Ok(changed)
}

fn portable(exe: &Path) -> Result<bool> {
    let owner = fs::metadata(exe)?.uid();
    let user = rustix::process::geteuid();
    if user.is_root() || owner != user.as_raw() {
        return Ok(false);
    }
    // Cargo marks its target folders; `target/release/zenless-launcher` sits two levels in.
    let cargo =
        exe.ancestors().skip(1).take(3).any(|dir| {
            dir.join("CACHEDIR.TAG").is_file() && dir.join(".rustc_info.json").is_file()
        });
    Ok(!cargo)
}

fn data_home() -> Result<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .context("No data directory")
}

fn desktop_entry(exe: &Path) -> Result<String> {
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Zenless Launcher\n\
         GenericName=Game Launcher\n\
         Comment=Install, update and play Zenless Zone Zero with Proton\n\
         Exec={}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=Game;\n\
         StartupNotify=true\n\
         StartupWMClass={APP_ID}\n\
         {MANAGED}\n",
        exec_arg(exe)?
    ))
}

/// Quote a path as one `Exec` argument: the Exec quoting rules first, then the string
/// escaping every desktop entry value goes through.
fn exec_arg(path: &Path) -> Result<String> {
    let path = path
        .to_str()
        .context("The launcher's path is not valid UTF-8")?;
    ensure!(
        !path.contains(['\n', '\r']),
        "The launcher's path contains a line break"
    );
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    Ok(quoted.replace('\\', "\\\\"))
}

fn write_if_changed(path: &Path, content: &[u8]) -> Result<bool> {
    if fs::read(path).is_ok_and(|existing| existing == content) {
        return Ok(false);
    }
    let dir = path.parent().context("No parent folder")?;
    fs::create_dir_all(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(content)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    tmp.persist(path)
        .with_context(|| format!("Cannot write {}", path.display()))?;
    Ok(true)
}
