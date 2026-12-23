//! Construct process arguments. Paths are never interpolated into shell commands.
use crate::backend::{Settings, official_shortcut};
use crate::{proton, umu, xxmi};
use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn home() -> Result<PathBuf> {
    Ok(PathBuf::from(
        env::var_os("HOME").context("HOME is not set")?,
    ))
}
/// Unity's switch for Direct3D 12, which Zenless supports.
pub const DX12_FLAG: &str = "-force-d3d12";

/// Optional programs that change how the game runs, when they are installed.
#[derive(Clone, Copy, Debug)]
pub struct Extras {
    pub game_performance: bool,
    pub mangohud: bool,
}

impl Extras {
    pub fn detect() -> Self {
        Self {
            game_performance: game_performance().is_some(),
            mangohud: proton::find_in_path("mangohud").is_some(),
        }
    }
}

/// `game-performance` from `CachyOS`. It refuses to run anything without one of these profile tools.
fn game_performance() -> Option<PathBuf> {
    ["powerprofilesctl", "tlpctl"]
        .iter()
        .any(|tool| proton::find_in_path(tool).is_some())
        .then(|| proton::find_in_path("game-performance"))?
}

fn steam_dir() -> Result<PathBuf> {
    proton::steam_dir().context("Cannot find a Steam installation directory")
}

impl Settings {
    pub fn runner(&self) -> Option<PathBuf> {
        self.proton.clone().or_else(|| {
            let path = steam_dir()
                .ok()?
                .join("steamapps/common/Proton - Experimental/proton");
            path.is_file().then_some(path)
        })
    }

    pub fn runner_name(&self) -> String {
        let Some(path) = self.runner() else {
            return "Choose runner".into();
        };
        let name = if path.ends_with("proton") {
            path.parent().and_then(Path::file_name)
        } else {
            path.file_name()
        };
        name.unwrap_or_default()
            .to_string_lossy()
            .replace("Proton - Experimental", "Proton Experimental")
    }

    /// Whether Play starts the game itself, rather than the official launcher's shortcut.
    pub fn plays_directly(&self) -> bool {
        self.official_shortcut.is_none() || self.proton.is_some() || self.zzmi_enabled
    }

    pub fn game_path(&self) -> Result<PathBuf> {
        self.game_dir
            .clone()
            .map_or_else(|| Ok(home()?.join("Games/Zenless")), Ok)
    }

    pub fn compat_dir(&self) -> Result<PathBuf> {
        // The file preparation, Proton and wineserver must all use the same prefix.
        if let Some(override_dir) = self.environment.get("STEAM_COMPAT_DATA_PATH") {
            return Ok(PathBuf::from(override_dir));
        }
        self.prefix.clone().map_or_else(
            || Ok(home()?.join(".local/share/zenless-launcher/compatdata")),
            Ok,
        )
    }

    /// What XXMI should apply when it starts the game for ZZMI.
    pub fn xxmi_options(&self) -> xxmi::Options {
        xxmi::Options {
            shader_cache: self.shader_cache,
            launch_args: self.launch_args.clone(),
        }
    }

    /// Arguments for a direct launch, including the Direct3D 12 switch when enabled.
    pub fn game_args(&self) -> Vec<String> {
        let mut args = self.launch_args.clone();
        if self.dx12 && !args.iter().any(|a| a == DX12_FLAG) {
            args.push(DX12_FLAG.into());
        }
        args
    }

    /// The XXMI folder (older settings stored the path of `XXMI Launcher.exe`).
    pub fn xxmi_root(&self) -> Option<PathBuf> {
        self.xxmi.as_deref().map(xxmi::root_of)
    }

    /// `program`, run through `game-performance` when that is on and installed.
    fn boosted(&self, program: &Path) -> Command {
        match game_performance().filter(|_| self.game_performance) {
            Some(wrapper) => {
                let mut command = Command::new(wrapper);
                command.arg(program);
                command
            }
            None => Command::new(program),
        }
    }

    /// Waits until every program in the Proton prefix has exited. XXMI quits a few seconds
    /// after starting the game, and games may outlive the process Proton waited for.
    fn wait_command(&self) -> Option<Command> {
        let tool = self.runner()?.parent()?.to_path_buf();
        let wineserver = ["files/bin/wineserver", "dist/bin/wineserver"]
            .iter()
            .map(|p| tool.join(p))
            .find(|p| p.is_file())?;
        // Boosted as well, because XXMI's launch ends long before the game does.
        let mut command = self.boosted(&wineserver);
        command
            .arg("-w")
            .env("WINEPREFIX", self.compat_dir().ok()?.join("pfx"));
        Some(command)
    }

    pub fn shortcut_command(&self) -> Result<Command> {
        let shortcut = self
            .official_shortcut
            .as_deref()
            .context("Choose an official launcher shortcut first.")?;
        official_shortcut(shortcut)?;
        let mut command = Command::new("gio");
        command.arg("launch").arg(shortcut);
        Ok(command)
    }

    /// Start the game, or XXMI for ZZMI, with the `umu-run` at `umu`.
    pub fn play_command(&self, umu: &Path) -> Result<Command> {
        let runner = self.chosen_runner()?;
        ensure!(
            runner.is_absolute() && runner.is_file(),
            "Proton executable not found: {}",
            runner.display()
        );
        let tool = runner.parent().context("Missing Proton folder")?;
        let label = tool.file_name().unwrap_or_default().to_string_lossy();
        if let Err(problem) = proton::check(tool, &label) {
            anyhow::bail!("The selected Proton build cannot be used. {problem}");
        }
        let game = self.game_path()?.join("ZenlessZoneZero.exe");
        ensure!(
            game.is_absolute() && game.is_file(),
            "Choose the game folder containing ZenlessZoneZero.exe in launcher settings."
        );
        let (target, zzmi_ready) = if self.zzmi_enabled {
            let root = self
                .xxmi_root()
                .context("Set up ZZMI in ZZMI settings first.")?;
            let ready = xxmi::inspect(&root)?.zzmi_installed;
            (xxmi::exe(&root), ready)
        } else {
            (game, false)
        };
        ensure!(
            target.is_absolute() && target.is_file(),
            "Executable not found: {}",
            target.display()
        );
        let mut command = self.umu_command(self.boosted(umu))?;
        if self.mangohud {
            // Turns on MangoHud's Vulkan layer, which draws over DXVK and VKD3D-Proton.
            command.env("MANGOHUD", "1");
        }
        command
            .current_dir(target.parent().context("Missing program folder")?)
            .arg(&target);
        if self.zzmi_enabled {
            // The runtime's container always has the program's own folder and the home folder.
            // XXMI also needs the rest of its folder and the game, wherever they are.
            self.share_folders(&mut command)?;
            // Until ZZMI is installed, XXMI opens its window so it can be installed there.
            if zzmi_ready {
                command.arg("--nogui");
            }
            command.args(["--xxmi", "ZZMI"]);
        } else {
            // With ZZMI, the arguments reach the game through XXMI's launch options.
            command.args(self.game_args());
        }
        Ok(command)
    }

    fn chosen_runner(&self) -> Result<PathBuf> {
        self.runner()
            .context("Choose the Proton executable in Proton settings.")
    }

    fn share_folders(&self, command: &mut Command) -> Result<()> {
        const SHARED: &str = "PRESSURE_VESSEL_FILESYSTEMS_RW";
        let mut folders = vec![self.game_path()?];
        folders.extend(self.xxmi_root());
        let existing = self
            .environment
            .get(SHARED)
            .map(Into::into)
            .or_else(|| env::var_os(SHARED));
        if let Some(existing) = existing {
            folders.extend(env::split_paths(&existing).filter(|p| p.is_absolute()));
        }
        command.env(
            SHARED,
            env::join_paths(folders).context("A folder name contains a colon")?,
        );
        Ok(())
    }

    /// Tell `command`, which runs umu, about the chosen Proton build and prefix.
    fn umu_command(&self, mut command: Command) -> Result<Command> {
        let runner = self.chosen_runner()?;
        let compat = self.compat_dir()?;
        ensure!(
            compat.is_absolute(),
            "Select an absolute Proton compatibility directory."
        );
        command
            .envs(umu::DEFAULTS)
            .envs(&self.environment)
            // Last, because these are chosen in Proton settings.
            .env("WINEPREFIX", compat)
            .env(
                "PROTONPATH",
                runner.parent().context("Missing Proton folder")?,
            );
        Ok(command)
    }

    /// Run with the game's own Microsoft shader compiler in the Proton prefix, because Wine's
    /// can crash while loading. It stays until the game exits, even if XXMI exits first.
    pub fn run_game(
        &self,
        command: &mut Command,
        umu: &Path,
        say: &dyn Fn(umu::Stage),
    ) -> Result<()> {
        let compat = self.compat_dir()?;
        fs::create_dir_all(&compat)?;
        if self.zzmi_enabled {
            // XXMI writes the game's graphics settings here before starting it, and fails if
            // the folder is missing. The game itself only creates it on its first start.
            let settings = "ZenlessZoneZero_Data/Persistent/LocalStorage";
            fs::create_dir_all(self.game_path()?.join(settings))
                .context("Could not prepare the game's settings folder")?;
        }
        let system = compat.join("pfx/drive_c/windows/system32");
        let compiler = system.join("d3dcompiler_47.dll");
        let backup = compiler.with_extension("dll.zenless-wine");
        // Serialise changes across launcher instances without taking Proton's pfx.lock.
        let lock = fs::File::open(&compat)?;
        lock.try_lock()
            .context("This Proton prefix is already in use.")?;
        let game = self.game_path()?;
        if !compat.join("pfx/system.reg").is_file() {
            // Ask Proton to initialise a new prefix before examining its Wine DLLs.
            let mut create = self.umu_command(Command::new(umu))?;
            create.env("PROTON_VERB", "getcompatpath").arg(&game);
            umu::run(&mut create, say).context("Could not initialise the Proton prefix")?;
        }

        let interrupted = backup.try_exists()?;
        // Also true for a link to a Proton build that has been removed.
        let missing = !compiler.try_exists()?;
        if !interrupted && !missing && !wine_builtin(&compiler)? {
            // Lutris, for example, can have its own native compiler installed.
            return self.run_and_wait(command, say);
        }
        let source = game.join("ZenlessZoneZero_Data/Plugins/x86_64/d3dcompiler_47.dll");
        let native = match fs::read(&source) {
            Ok(bytes) if bytes.starts_with(b"MZ") => bytes,
            // Only ZZMI is known to need it, so a damaged copy must not block a plain launch.
            _ if !self.zzmi_enabled && !interrupted => return self.run_and_wait(command, say),
            Ok(_) => anyhow::bail!("Invalid game shader compiler. Repair the game files."),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "Cannot read the game's shader compiler at {}",
                        source.display()
                    )
                });
            }
        };
        if interrupted {
            restore_compiler(&compiler, &backup, &native)?;
        }

        // Never write through a DLL symlink or expose an incomplete copy to Wine.
        let mut staged = tempfile::NamedTempFile::new_in(&system)?;
        staged.write_all(&native)?;
        if missing && !interrupted {
            // There is no Wine file to put back, so the prefix keeps the real compiler.
            staged
                .persist(&compiler)
                .map_err(|error| error.error)
                .context("Cannot install the game's shader compiler")?;
            return self.run_and_wait(command, say);
        }
        fs::hard_link(&compiler, &backup).context("Cannot back up Wine's shader compiler")?;
        if let Err(error) = staged.persist(&compiler) {
            fs::remove_file(&backup)?;
            return Err(error.error).context("Cannot install the game's shader compiler");
        }
        let result = self.run_and_wait(command, say);
        restore_compiler(&compiler, &backup, &native)?;
        result
    }

    fn run_and_wait(&self, command: &mut Command, say: &dyn Fn(umu::Stage)) -> Result<()> {
        let result = umu::run(command, say);
        if let Some(mut wait) = self.wait_command() {
            wait.stdin(Stdio::null()).status()?;
        }
        result
    }
}

/// Same PE-header markers Proton checks before replacing a Wine library.
fn wine_builtin(path: &Path) -> Result<bool> {
    let mut header = [0; 84];
    let mut file =
        fs::File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    file.read_exact(&mut header)?;
    Ok(header[64..].starts_with(b"Wine builtin DLL")
        || header[64..].starts_with(b"Wine placeholder DLL"))
}

fn restore_compiler(compiler: &Path, backup: &Path, native: &[u8]) -> Result<()> {
    ensure!(
        wine_builtin(backup)? && (!compiler.try_exists()? || fs::read(compiler)? == native),
        "The shader compiler changed. Wine's backup was left at {}.",
        backup.display()
    );
    fs::rename(backup, compiler).context("Cannot restore Wine's shader compiler")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn direct_and_zzmi_commands_keep_paths_and_arguments_separate() {
        let dir = env::temp_dir().join(format!("zenless launch test {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let game = dir.join("ZenlessZoneZero.exe");
        let xxmi_root = dir.join("xxmi");
        let xxmi = xxmi::exe(&xxmi_root);
        fs::create_dir_all(xxmi.parent().unwrap()).unwrap();
        fs::write(&game, []).unwrap();
        fs::write(&xxmi, []).unwrap();
        let tool = proton::tests::fake_tool("launch");
        let mut config = Settings {
            game_dir: Some(dir.clone()),
            proton: Some(env::current_exe().unwrap()),
            prefix: Some(dir.clone()),
            launch_args: vec!["one argument".into()],
            game_performance: false,
            ..Settings::default()
        };
        let umu = Path::new("/usr/bin/umu-run");
        // An arbitrary executable is not a Proton build.
        let err = config.play_command(umu).unwrap_err().to_string();
        assert!(err.contains("cannot be used"), "{err}");
        config.proton = Some(tool.join("proton"));
        let direct = config.play_command(umu).unwrap();
        assert_eq!(
            direct.get_args().collect::<Vec<_>>(),
            [game.to_str().unwrap(), "one argument"]
        );
        assert!(
            direct
                .get_envs()
                .any(|(k, v)| k == "WINEPREFIX" && v == Some(dir.as_os_str()))
        );
        config.zzmi_enabled = true;
        assert!(config.play_command(umu).is_err());
        // Older settings stored the exe; it resolves to the same folder.
        config.xxmi = Some(xxmi.clone());
        assert_eq!(config.xxmi_root().as_deref(), Some(xxmi_root.as_path()));
        config.xxmi = Some(xxmi_root.clone());
        let first = config.play_command(umu).unwrap();
        assert_eq!(
            first.get_args().collect::<Vec<_>>(),
            [xxmi.to_str().unwrap(), "--xxmi", "ZZMI"],
            "XXMI shows its window until ZZMI is installed"
        );
        fs::create_dir_all(xxmi_root.join("ZZMI/Core")).unwrap();
        fs::write(xxmi_root.join("ZZMI/d3dx.ini"), []).unwrap();
        let modded = config.play_command(umu).unwrap();
        assert_eq!(
            modded.get_args().collect::<Vec<_>>(),
            [xxmi.to_str().unwrap(), "--nogui", "--xxmi", "ZZMI"]
        );
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(tool).unwrap();
    }

    #[test]
    fn legacy_settings_default_to_no_mods() {
        let settings: Settings = serde_json::from_str(r#"{"game_dir":"/tmp/ZZZ"}"#).unwrap();
        assert!(!settings.zzmi_enabled);
        assert!(settings.xxmi.is_none());
    }
}
