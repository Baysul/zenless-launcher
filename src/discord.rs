//! Shows the game as the user's Discord status, through the socket that Discord opens for games.
//! Discord also looks for games by itself, but it only recognises Zenless in a folder named
//! `ZenlessZoneZero Game`.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{ErrorKind, Read as _, Write as _},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Zenless Zone Zero in Discord's game list, which gives the status its name and icon.
const APPLICATION: &str = "1257819671114289184";
/// How often to look for the game, and for Discord while it is closed.
const INTERVAL: Duration = Duration::from_secs(5);
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REPLY: usize = 1024 * 1024;

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;

/// Shows the status whenever the game is running, until this is dropped.
pub struct Status {
    _alive: Sender<()>,
}

impl Status {
    pub fn start() -> Self {
        let (alive, dropped) = mpsc::channel();
        thread::spawn(move || follow_game(&dropped));
        Self { _alive: alive }
    }
}

fn follow_game(dropped: &Receiver<()>) {
    let mut game = None;
    // Discord removes the status when its connection closes.
    let mut connection: Option<UnixStream> = None;
    let mut reported = false;
    while dropped.recv_timeout(INTERVAL) == Err(RecvTimeoutError::Timeout) {
        let pid = game_pid();
        if game.map(|(pid, _)| pid) != pid {
            game = pid.map(|pid| (pid, SystemTime::now()));
            connection = None;
        }
        let Some((pid, since)) = game else { continue };
        if connection.as_mut().is_some_and(is_open) {
            continue;
        }
        connection = connect().and_then(|stream| match show(stream, pid, since) {
            Ok(stream) => Some(stream),
            Err(error) => {
                if !reported {
                    eprintln!("Discord status failed: {error:#}");
                    reported = true;
                }
                None
            }
        });
    }
}

/// The running game. Wine gives each process the command line of its Windows program.
fn game_pid() -> Option<u32> {
    fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let command = fs::read(entry.path().join("cmdline")).ok()?;
        let program = command.split(|b| *b == 0).next()?;
        let name = program.rsplit(|b| matches!(b, b'\\' | b'/')).next()?;
        name.eq_ignore_ascii_case(b"ZenlessZoneZero.exe")
            .then_some(pid)
    })
}

fn connect() -> Option<UnixStream> {
    let base = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .iter()
        .find_map(|name| env::var_os(name).filter(|dir| !dir.is_empty()))
        .map_or_else(|| "/tmp".into(), PathBuf::from);
    [
        "",
        // Flatpak and Snap keep Discord's socket in a folder of its own.
        "app/com.discordapp.Discord",
        ".flatpak/com.discordapp.Discord/xdg-run",
        ".flatpak/dev.vencord.Vesktop/xdg-run",
        "snap.discord",
    ]
    .iter()
    .flat_map(|folder| {
        let folder = base.join(folder);
        (0..10).map(move |n| folder.join(format!("discord-ipc-{n}")))
    })
    .find_map(|socket| UnixStream::connect(socket).ok())
}

fn show(mut stream: UnixStream, pid: u32, since: SystemTime) -> Result<UnixStream> {
    stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
    stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
    let hello = json!({ "v": 1, "client_id": APPLICATION });
    request(&mut stream, HANDSHAKE, &hello)?;
    let start = u64::try_from(since.duration_since(UNIX_EPOCH)?.as_millis())?;
    let activity = json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": pid, "activity": { "timestamps": { "start": start } } },
        "nonce": "1",
    });
    request(&mut stream, FRAME, &activity)?;
    stream.set_nonblocking(true)?;
    Ok(stream)
}

/// Send one message and wait for Discord to accept it. Both directions use the same framing:
/// the kind of message and its length, then JSON.
fn request(stream: &mut UnixStream, kind: u32, message: &Value) -> Result<()> {
    let body = message.to_string();
    let mut frame = kind.to_le_bytes().to_vec();
    frame.extend(u32::try_from(body.len())?.to_le_bytes());
    frame.extend(body.as_bytes());
    stream.write_all(&frame)?;

    let (mut kind, mut size) = ([0; 4], [0; 4]);
    stream.read_exact(&mut kind)?;
    stream.read_exact(&mut size)?;
    let size = usize::try_from(u32::from_le_bytes(size))?;
    ensure!(size <= MAX_REPLY, "Discord sent an oversized reply");
    let mut body = vec![0; size];
    stream.read_exact(&mut body)?;
    let reply: Value = serde_json::from_slice(&body)?;
    ensure!(
        u32::from_le_bytes(kind) == FRAME && reply["evt"] != "ERROR",
        "Discord replied {reply}"
    );
    Ok(())
}

/// Whether Discord is still connected. Anything else it has sent is not needed.
fn is_open(stream: &mut UnixStream) -> bool {
    let mut unused = [0; 4096];
    loop {
        match stream.read(&mut unused) {
            Ok(0) => return false,
            Ok(_) => {}
            Err(error) => return error.kind() == ErrorKind::WouldBlock,
        }
    }
}
