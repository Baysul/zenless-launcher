//! Find Proton builds that Steam knows about and check that this launcher can run them.
//!
//! umu runs `<tool>/proton` as the tool manifest says, so a usable tool must ship both, the
//! interpreter must exist, and the bundled Wine must start here.
use crate::catalog;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Valve build installed as a Steam app (steamapps/common).
    Steam,
    /// A tool in a user `compatibilitytools.d`.
    Custom,
    /// A tool installed by the system package manager.
    System,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::Custom => "Custom",
            Self::System => "System",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Tool {
    pub name: String,
    pub version: Option<String>,
    pub dir: PathBuf,
    pub origin: Origin,
    /// Why the launcher cannot use this tool. `None` means it passed validation.
    pub problem: Option<String>,
    /// Build time from the `version` file (Unix seconds).
    pub built: Option<i64>,
    /// The release this build holds, when known, so it can be updated.
    pub source: Option<catalog::Source>,
    /// The name Steam stores in per-game compatibility tool choices.
    pub steam_name: Option<String>,
    pub steam_use: SteamUse,
    /// A real folder in a user `compatibilitytools.d`, so it may be deleted here.
    pub removable: bool,
}

/// How Steam's own settings refer to a compatibility tool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SteamUse {
    /// Games that Steam is told to run with this tool.
    pub games: usize,
    /// Steam's default tool for all Windows games.
    pub default: bool,
}

impl SteamUse {
    pub fn describe(self) -> Option<String> {
        match (self.default, self.games) {
            (true, _) => Some("Steam uses it as the default for Windows games.".into()),
            (false, 0) => None,
            (false, 1) => Some("Steam uses it for 1 game.".into()),
            (false, n) => Some(format!("Steam uses it for {n} games.")),
        }
    }
}

impl Tool {
    pub fn proton(&self) -> PathBuf {
        self.dir.join("proton")
    }

    pub fn usable(&self) -> bool {
        self.problem.is_none()
    }

    /// Version text worth showing next to the name (omitted when the name already says it).
    pub fn detail(&self) -> String {
        let shown = self
            .version
            .as_deref()
            .filter(|v| !self.name.to_lowercase().contains(&v.to_lowercase()));
        match shown {
            Some(version) => format!("{} · {version}", self.origin.label()),
            None => self.origin.label().to_owned(),
        }
    }
}

fn home() -> Option<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub fn data_home() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".local/share")))
}

/// Steam client installations as resolved paths, in Steam's own lookup order, without
/// duplicates (`~/.steam/root` is normally a symlink to `~/.local/share/Steam`).
pub fn steam_roots() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(home) = home() {
        candidates.push(home.join(".steam/root"));
        candidates.push(home.join(".steam/steam"));
    }
    if let Some(data) = data_home() {
        candidates.push(data.join("Steam"));
    }
    if let Some(home) = home() {
        candidates.push(home.join(".var/app/com.valvesoftware.Steam/data/Steam"));
        candidates.push(home.join("snap/steam/common/.local/share/Steam"));
    }
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .filter_map(|p| fs::canonicalize(p).ok())
        .filter(|p| p.is_dir() && seen.insert(p.clone()))
        .collect()
}

/// Resolve symlinks so the same tool reached through different paths compares equal.
pub fn resolved(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The main Steam installation.
pub fn steam_dir() -> Option<PathBuf> {
    steam_roots()
        .into_iter()
        .next()
        .or_else(|| data_home().map(|d| d.join("Steam")))
}

/// Where the launcher installs downloaded tools (Steam picks them up from here too).
pub fn user_tools_dir() -> Option<PathBuf> {
    steam_dir().map(|d| d.join("compatibilitytools.d"))
}

fn system_tool_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        env::var_os("XDG_DATA_DIRS").map_or_else(Vec::new, |v| env::split_paths(&v).collect());
    dirs.extend(["/usr/local/share", "/usr/share"].map(PathBuf::from));
    let mut out: Vec<PathBuf> = dirs
        .into_iter()
        .filter(|d| d.is_absolute())
        .map(|d| d.join("steam/compatibilitytools.d"))
        .collect();
    out.push(PathBuf::from("/opt/steam/compatibilitytools.d"));
    out
}

fn library_folders(root: &Path) -> Vec<PathBuf> {
    let mut libraries = vec![root.to_path_buf()];
    let file = root.join("steamapps/libraryfolders.vdf");
    if let Some(tree) = fs::read_to_string(file).ok().and_then(|t| vdf::parse(&t))
        && let Some(folders) = tree.get("libraryfolders")
    {
        libraries.extend(
            folders
                .entries()
                .filter_map(|(_, entry)| entry.get("path")?.text())
                .map(PathBuf::from),
        );
    }
    libraries
}

/// Every Proton build Steam would offer, plus anything in `compatibilitytools.d` that is
/// not usable here (reported with a reason rather than hidden). Runs a short probe per tool.
pub fn discover() -> Vec<Tool> {
    let mut seen = HashSet::new();
    let mut tools = Vec::new();
    let mut add = |dir: PathBuf, origin: Origin, tools: &mut Vec<Tool>| {
        let dir = resolved(&dir);
        if seen.insert(dir.clone()) {
            tools.push(inspect(&dir, origin));
        }
    };
    let roots = steam_roots();
    for root in &roots {
        for dir in subdirs(&root.join("compatibilitytools.d")) {
            if dir.join("compatibilitytool.vdf").is_file() || dir.join("proton").exists() {
                add(dir, Origin::Custom, &mut tools);
            }
        }
    }
    if let Some(extra) = env::var_os("STEAM_EXTRA_COMPAT_TOOLS_PATHS") {
        for base in env::split_paths(&extra) {
            for dir in subdirs(&base) {
                if dir.join("compatibilitytool.vdf").is_file() {
                    add(dir, Origin::Custom, &mut tools);
                }
            }
        }
    }
    for base in system_tool_dirs() {
        for dir in subdirs(&base) {
            if dir.join("compatibilitytool.vdf").is_file() {
                add(dir, Origin::System, &mut tools);
            }
        }
    }
    let mut libraries = HashSet::new();
    for root in &roots {
        for library in library_folders(root) {
            if !libraries.insert(resolved(&library)) {
                continue;
            }
            for dir in subdirs(&library.join("steamapps/common")) {
                let official = dir
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("Proton"));
                // Skips the EasyAntiCheat and BattlEye runtimes, which are not Proton builds.
                if official && dir.join("proton").exists() {
                    add(dir, Origin::Steam, &mut tools);
                }
            }
        }
    }
    let usage = steam_usage(&roots);
    for tool in &mut tools {
        if let Some(name) = &tool.steam_name {
            tool.steam_use = usage.get(name).copied().unwrap_or_default();
        }
    }
    sort(&mut tools);
    tools
}

/// Per-game tool choices from each Steam installation's `config/config.vdf`.
fn steam_usage(roots: &[PathBuf]) -> HashMap<String, SteamUse> {
    let mut usage: HashMap<String, SteamUse> = HashMap::new();
    for root in roots {
        let Some(tree) = fs::read_to_string(root.join("config/config.vdf"))
            .ok()
            .and_then(|t| vdf::parse(&t))
        else {
            continue;
        };
        let mapping = [
            "InstallConfigStore",
            "Software",
            "Valve",
            "Steam",
            "CompatToolMapping",
        ]
        .iter()
        .try_fold(&tree, |node, key| node.get(key));
        for (app, entry) in mapping.into_iter().flat_map(vdf::Value::entries) {
            let Some(name) = entry.get("name").and_then(vdf::Value::text) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let slot = usage.entry(name.to_owned()).or_default();
            if app == "0" {
                slot.default = true;
            } else {
                slot.games += 1;
            }
        }
    }
    usage
}

/// Whether `dir` is a real folder (not a link) directly inside a Steam user
/// `compatibilitytools.d`, the only place builds may be updated or removed.
pub fn removable(dir: &Path) -> bool {
    let real_folder = fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir());
    let visible = dir
        .file_name()
        .is_some_and(|n| !n.to_string_lossy().starts_with('.'));
    let parent = dir.parent().map(resolved);
    real_folder
        && visible
        && parent.is_some_and(|parent| {
            steam_roots()
                .iter()
                .any(|root| resolved(&root.join("compatibilitytools.d")) == parent)
        })
}

pub fn sort(tools: &mut [Tool]) {
    tools.sort_by(|a, b| {
        a.problem
            .is_some()
            .cmp(&b.problem.is_some())
            .then_with(|| natural(&a.name, &b.name))
            .then_with(|| a.dir.cmp(&b.dir))
    });
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    dirs.sort();
    dirs
}

/// Read a tool's metadata and validate it.
pub fn inspect(dir: &Path, origin: Origin) -> Tool {
    let folder = dir
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let manifest = fs::read_to_string(dir.join("compatibilitytool.vdf"))
        .ok()
        .and_then(|t| vdf::parse(&t));
    let first = manifest
        .as_ref()
        .and_then(|tree| tree.get("compatibilitytools")?.get("compat_tools"))
        .and_then(|tools| tools.entries().next());
    let steam_name = first.map(|(key, _)| key.clone());
    let declared = first
        .and_then(|(_, tool)| tool.get("display_name")?.text())
        .map(str::to_owned);
    let name = declared
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| folder.replace("Proton - Experimental", "Proton Experimental"));
    // Format: "<build timestamp> <version>"
    let version_file = fs::read_to_string(dir.join("version")).unwrap_or_default();
    let mut words = version_file.split_whitespace();
    let (first, second) = (words.next(), words.next());
    let built = second.and(first).and_then(|t| t.parse().ok());
    let version = second.or(first).map(str::to_owned);
    let problem = check(dir, &format!("{folder} {name}")).err();
    let custom = origin == Origin::Custom;
    Tool {
        source: custom
            .then(|| catalog::source_of(dir, &folder, version.as_deref()))
            .flatten(),
        removable: custom && removable(dir),
        name,
        version,
        built,
        dir: dir.to_path_buf(),
        origin,
        problem,
        steam_name,
        steam_use: SteamUse::default(),
    }
}

/// Validate a tool directory. `label` is searched for CPU level hints.
pub fn check(dir: &Path, label: &str) -> Result<(), String> {
    if let Some(command) = manifest_command(dir) {
        let program = command.split_whitespace().next().unwrap_or_default();
        if program.trim_start_matches('/') != "proton" {
            let program = program.trim_start_matches('/');
            return Err(format!(
                "Not a Proton build. Steam starts it with {program}."
            ));
        }
    }
    let proton = dir.join("proton");
    let meta = fs::metadata(&proton).map_err(|_| "No proton script in this folder.".to_owned())?;
    if !meta.is_file() {
        return Err("No proton script in this folder.".into());
    }
    if !executable(&meta) {
        return Err("The proton script is not executable.".into());
    }
    if !dir.join("toolmanifest.vdf").is_file() {
        return Err("No toolmanifest.vdf, which names the Steam runtime it needs.".into());
    }
    check_interpreter(&proton)?;
    if let Some(level) = cpu_level(label)
        && !cpu_supports(level)
    {
        return Err(format!(
            "Built for x86-64-v{level}, which this CPU does not support."
        ));
    }
    let wine = ["files/bin/wine", "dist/bin/wine"]
        .iter()
        .map(|w| dir.join(w))
        .find(|w| w.is_file());
    match wine {
        Some(wine) => probe(&wine),
        // Older Valve builds unpack Wine on first run.
        None if dir.join("proton_dist.tar").is_file() => Ok(()),
        None => Err("Wine files are missing. The build may be incomplete.".into()),
    }
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}
#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    true
}

fn manifest_command(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join("toolmanifest.vdf")).ok()?;
    let tree = vdf::parse(&text)?;
    tree.get("manifest")?
        .get("commandline")?
        .text()
        .map(str::to_owned)
}

fn check_interpreter(script: &Path) -> Result<(), String> {
    let mut head = [0u8; 256];
    let n = fs::File::open(script)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|e| format!("Cannot read the proton script: {e}."))?;
    let head = &head[..n];
    if head.starts_with(b"\x7fELF") {
        return Ok(());
    }
    let Some(line) = head.strip_prefix(b"#!") else {
        return Err("The proton script is not a program.".into());
    };
    let line = String::from_utf8_lossy(line.split(|&b| b == b'\n').next().unwrap_or_default());
    let mut words = line.split_whitespace();
    let interpreter = words.next().unwrap_or_default();
    let program = if interpreter.ends_with("/env") {
        words.find(|w| !w.starts_with('-') && !w.contains('='))
    } else {
        Some(interpreter)
    };
    let Some(program) = program else {
        return Err("The proton script has an invalid interpreter line.".into());
    };
    let found = if program.contains('/') {
        Path::new(program).is_file()
    } else {
        find_in_path(program).is_some()
    };
    if found {
        Ok(())
    } else {
        let short = program.rsplit('/').next().unwrap_or(program);
        Err(format!("Needs {short}, which is not installed."))
    }
}

pub fn find_in_path(program: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

/// Builds named for a micro-architecture level (for example `x86_64_v3`) crash on older CPUs.
pub fn cpu_level(label: &str) -> Option<u8> {
    let label = label.to_lowercase().replace('-', "_");
    (2..=4)
        .rev()
        .find(|level| label.contains(&format!("x86_64_v{level}")))
}

#[cfg(target_arch = "x86_64")]
pub fn cpu_supports(level: u8) -> bool {
    use std::arch::is_x86_feature_detected as has;
    let v2 = has!("cmpxchg16b")
        && has!("popcnt")
        && has!("sse3")
        && has!("ssse3")
        && has!("sse4.1")
        && has!("sse4.2");
    let v3 = v2
        && has!("avx")
        && has!("avx2")
        && has!("bmi1")
        && has!("bmi2")
        && has!("f16c")
        && has!("fma")
        && has!("lzcnt")
        && has!("movbe")
        && has!("xsave");
    let v4 = v3
        && has!("avx512f")
        && has!("avx512bw")
        && has!("avx512cd")
        && has!("avx512dq")
        && has!("avx512vl");
    match level {
        2 => v2,
        3 => v3,
        4 => v4,
        _ => true,
    }
}
#[cfg(not(target_arch = "x86_64"))]
pub fn cpu_supports(_: u8) -> bool {
    false
}

/// `wine --version` only prints the build. It does not start wineserver or touch a prefix.
fn probe(wine: &Path) -> Result<(), String> {
    let mut child = Command::new(wine)
        .arg("--version")
        .env("WINEDEBUG", "-all")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Wine cannot start: {e}."))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!("Wine does not run on this system ({status})."));
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Wine did not respond.".into());
            }
            Err(e) => return Err(format!("Wine cannot start: {e}.")),
        }
    }
}

/// Case-insensitive ordering that compares digit runs as numbers (Proton 9 before Proton 10).
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(c);
                        it.next();
                    }
                    digits.trim_start_matches('0').to_owned()
                };
                let (x, y) = (take(&mut a), take(&mut b));
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Just enough of Valve's `KeyValues` text format for Steam manifests.
pub mod vdf {
    #[derive(Debug)]
    pub enum Value {
        Text(String),
        Map(Vec<(String, Value)>),
    }

    impl Value {
        pub fn get(&self, key: &str) -> Option<&Value> {
            match self {
                Self::Map(entries) => entries
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v),
                Self::Text(_) => None,
            }
        }

        pub fn text(&self) -> Option<&str> {
            match self {
                Self::Text(t) => Some(t),
                Self::Map(_) => None,
            }
        }

        pub fn entries(&self) -> impl Iterator<Item = &(String, Value)> {
            match self {
                Self::Map(entries) => entries.iter(),
                Self::Text(_) => [].iter(),
            }
        }
    }

    enum Token {
        Text(String),
        Open,
        Close,
    }

    fn tokens(input: &str) -> Option<Vec<Token>> {
        let mut out = Vec::new();
        let mut chars = input.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                c if c.is_whitespace() => {}
                '{' => out.push(Token::Open),
                '}' => out.push(Token::Close),
                '/' if chars.peek() == Some(&'/') => {
                    for c in chars.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                '"' => {
                    let mut text = String::new();
                    loop {
                        match chars.next()? {
                            '"' => break,
                            '\\' => match chars.next()? {
                                'n' => text.push('\n'),
                                't' => text.push('\t'),
                                other => text.push(other),
                            },
                            other => text.push(other),
                        }
                    }
                    out.push(Token::Text(text));
                }
                c => {
                    let mut text = String::from(c);
                    while let Some(&n) = chars.peek() {
                        if n.is_whitespace() || n == '{' || n == '}' || n == '"' {
                            break;
                        }
                        text.push(n);
                        chars.next();
                    }
                    out.push(Token::Text(text));
                }
            }
        }
        Some(out)
    }

    /// An open block: its key (none for the document) and the entries read so far.
    type Frame = (Option<String>, Vec<(String, Value)>);

    /// Parse a document into a map of its top-level keys. Returns `None` if malformed.
    pub fn parse(input: &str) -> Option<Value> {
        let tokens = tokens(input)?;
        let mut stack: Vec<Frame> = vec![(None, Vec::new())];
        let mut key: Option<String> = None;
        for token in tokens {
            match token {
                Token::Text(text) => match key.take() {
                    Some(k) => stack.last_mut()?.1.push((k, Value::Text(text))),
                    None => key = Some(text),
                },
                Token::Open => stack.push((Some(key.take()?), Vec::new())),
                Token::Close => {
                    let (name, entries) = stack.pop()?;
                    stack.last_mut()?.1.push((name?, Value::Map(entries)));
                }
            }
        }
        let (_, entries) = stack.pop()?;
        (stack.is_empty() && key.is_none()).then_some(Value::Map(entries))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("zenless proton {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("files/bin")).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_exec(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A tool laid out like a real Proton release, with shell stand-ins for the programs.
    #[cfg(unix)]
    pub fn fake_tool(name: &str) -> PathBuf {
        let dir = fixture(name);
        write_exec(&dir.join("proton"), "#!/bin/sh\nexit 0\n");
        write_exec(&dir.join("files/bin/wine"), "#!/bin/sh\necho wine-11.0\n");
        fs::write(
            dir.join("toolmanifest.vdf"),
            "\"manifest\"\n{\n  \"commandline\" \"/proton %verb%\"\n}\n",
        )
        .unwrap();
        fs::write(
            dir.join("compatibilitytool.vdf"),
            "\"compatibilitytools\" { \"compat_tools\" { \"Test\" // name\n { \"install_path\" \".\" \"display_name\" \"Test Proton\" } } }",
        )
        .unwrap();
        fs::write(dir.join("version"), "1797266581 test-11.0-1\n").unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn complete_tool_is_usable_and_named_from_its_manifest() {
        let dir = fake_tool("good");
        let tool = inspect(&dir, Origin::Custom);
        assert_eq!(tool.problem, None);
        assert_eq!(tool.name, "Test Proton");
        assert_eq!(tool.version.as_deref(), Some("test-11.0-1"));
        assert_eq!(tool.detail(), "Custom · test-11.0-1");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn non_proton_compat_tools_are_rejected() {
        // Shaped like XLM: registered with Steam, but started through its own script.
        let dir = fixture("xlm");
        write_exec(&dir.join("xlm.sh"), "#!/bin/sh\n");
        fs::write(
            dir.join("toolmanifest.vdf"),
            "\"manifest\" { \"commandline\" \"/xlm.sh %verb%\" }",
        )
        .unwrap();
        let problem = inspect(&dir, Origin::Custom).problem.unwrap();
        assert!(problem.contains("xlm.sh"), "{problem}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn broken_tools_report_the_reason() {
        let dir = fake_tool("broken");
        write_exec(&dir.join("files/bin/wine"), "#!/bin/sh\nexit 1\n");
        assert!(check(&dir, "").unwrap_err().contains("does not run"));
        fs::remove_file(dir.join("files/bin/wine")).unwrap();
        assert!(check(&dir, "").unwrap_err().contains("Wine files"));
        write_exec(
            &dir.join("proton"),
            "#!/usr/bin/env zenless-no-such-python\n",
        );
        assert!(
            check(&dir, "")
                .unwrap_err()
                .contains("zenless-no-such-python")
        );
        fs::write(dir.join("proton"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(
            dir.join("proton"),
            std::os::unix::fs::PermissionsExt::from_mode(0o644),
        )
        .unwrap();
        assert!(check(&dir, "").unwrap_err().contains("not executable"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn steam_per_game_choices_are_counted() {
        let root = fixture("steam usage");
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(
            root.join("config/config.vdf"),
            r#""InstallConfigStore" { "Software" { "Valve" { "Steam" { "CompatToolMapping" {
                "0" { "name" "proton_experimental" "config" "" "priority" "75" }
                "39210" { "name" "xlm-rb" "config" "" "priority" "250" }
                "1" { "name" "GE-Proton11-11-x86_64" } "2" { "name" "GE-Proton11-11-x86_64" }
                "3" { "name" "" }
            } } } } }"#,
        )
        .unwrap();
        let usage = steam_usage(std::slice::from_ref(&root));
        let ge = usage["GE-Proton11-11-x86_64"];
        assert_eq!((ge.games, ge.default), (2, false));
        assert!(usage["proton_experimental"].default);
        assert_eq!(
            usage["xlm-rb"].describe().unwrap(),
            "Steam uses it for 1 game."
        );
        assert!(!usage.contains_key(""));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn micro_architecture_levels_are_read_from_names() {
        assert_eq!(cpu_level("Proton-Wineland Latest-x86_64_v3"), Some(3));
        assert_eq!(cpu_level("proton-cachyos-10.0-x86-64-v4"), Some(4));
        assert_eq!(cpu_level("GE-Proton11-11-x86_64"), None);
    }

    #[test]
    fn names_sort_by_number() {
        let mut names = [
            "GE-Proton11-10",
            "GE-Proton11-5",
            "dw-proton",
            "GE-Proton9-27",
        ];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(
            names,
            [
                "dw-proton",
                "GE-Proton9-27",
                "GE-Proton11-5",
                "GE-Proton11-10"
            ]
        );
    }

    #[test]
    fn library_manifest_lists_paths() {
        let text = r#""libraryfolders"
{
	"0" { "path" "/home/u/.local/share/Steam" "apps" { "1" "2" } }
	"1" { "path" "/mnt/Games \"SSD\"" }
}"#;
        let tree = vdf::parse(text).unwrap();
        let paths: Vec<_> = tree
            .get("libraryfolders")
            .unwrap()
            .entries()
            .filter_map(|(_, v)| v.get("path")?.text())
            .collect();
        assert_eq!(paths, ["/home/u/.local/share/Steam", "/mnt/Games \"SSD\""]);
        assert!(vdf::parse("\"a\" {").is_none());
    }
}
