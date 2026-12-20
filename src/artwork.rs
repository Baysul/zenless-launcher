//! `HoYoPlay`'s Global ZZZ splash. Keep the poster usable independently of video playback.
use crate::{Launcher, Page};
use anyhow::{Context as _, Result, ensure};
use gpui::{Context, ImageSource, RenderImage, Task, Window};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    thread,
    time::Duration,
};
use tempfile::NamedTempFile;

const FEED: &str = "https://sg-hyp-api.hoyoverse.com/hyp/hyp-connect/api/getAllGameBasicInfo?launcher_id=VYTpXlbWo8&language=en-us&game_id=U5hbdsT9W7";
const POSTER_LIMIT: u64 = 16 << 20;
const VIDEO_LIMIT: u64 = 96 << 20;

#[derive(Deserialize, Serialize)]
struct Background {
    background: Media,
    video: Option<Media>,
}

#[derive(Deserialize, Serialize)]
struct Media {
    url: String,
}

impl Media {
    fn url(&self) -> Result<Url> {
        let url = Url::parse(&self.url)?;
        ensure!(
            url.scheme() == "https"
                && url
                    .domain()
                    .is_some_and(|host| host.ends_with(".hoyoverse.com"))
                && url.port().is_none(),
            "Unexpected artwork origin"
        );
        Ok(url)
    }

    fn path(&self, dir: &Path) -> PathBuf {
        // Neither the network nor the saved manifest supplies a local filename.
        dir.join(hex::encode(Sha256::digest(self.url.as_bytes())))
    }

    fn validate(&self, path: &Path, video: bool) -> Result<()> {
        let url = self.url()?;
        let limit = if video { VIDEO_LIMIT } else { POSTER_LIMIT };
        let metadata = path.symlink_metadata()?;
        ensure!(
            metadata.is_file() && (1..=limit).contains(&metadata.len()),
            "Bad media size"
        );
        // HoYoPlay currently prefixes CDN filenames with a content checksum.
        if let Some((digest, _)) = url
            .path()
            .rsplit('/')
            .next()
            .and_then(|s| s.split_once('_'))
            && digest.len() == 32
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let mut hash = md5::Context::new();
            io::copy(&mut fs::File::open(path)?.take(limit + 1), &mut hash)?;
            ensure!(
                digest.eq_ignore_ascii_case(&format!("{:x}", hash.finalize())),
                "Incomplete artwork"
            );
        }
        if video {
            let mut header = [0; 4];
            fs::File::open(path)?.read_exact(&mut header)?;
            ensure!(header == [0x1a, 0x45, 0xdf, 0xa3], "Expected WebM");
        } else {
            let reader = image::ImageReader::open(path)?.with_guessed_format()?;
            let (w, h) = reader.into_dimensions()?;
            ensure!(
                w > 0
                    && h > 0
                    && w <= 8192
                    && h <= 8192
                    && u64::from(w) * u64::from(h) <= 20_000_000,
                "Unexpected image dimensions"
            );
        }
        Ok(())
    }

    fn fetch(&self, dir: &Path, video: bool, client: &Client) -> Result<PathBuf> {
        let path = self.path(dir);
        if self.validate(&path, video).is_ok() {
            return Ok(path);
        }
        let limit = if video { VIDEO_LIMIT } else { POSTER_LIMIT };
        let response = client.get(self.url()?).send()?.error_for_status()?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        ensure!(
            io::copy(&mut response.take(limit + 1), &mut tmp)? <= limit,
            "Artwork too large"
        );
        self.validate(tmp.path(), video)?;
        if !video {
            // A broken new poster must not replace a working offline one.
            image::ImageReader::open(tmp.path())?
                .with_guessed_format()?
                .decode()?;
        }
        tmp.persist(&path)?;
        Ok(path)
    }
}

fn latest(client: &Client) -> Result<Background> {
    let response = client
        .get(FEED)
        .timeout(Duration::from_secs(12))
        .send()?
        .error_for_status()?;
    let feed: serde_json::Value = serde_json::from_reader(response.take(1 << 20))?;
    let games = feed["data"]["game_info_list"]
        .as_array()
        .context("Missing game list")?;
    let game = games
        .iter()
        .find(|g| g["game"]["id"] == "U5hbdsT9W7" && g["game"]["biz"] == "nap_global")
        .context("Missing Global ZZZ entry")?;
    game["backgrounds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| serde_json::from_value::<Background>(item.clone()).ok())
        .find(|item| item.background.url().is_ok())
        .context("Missing ZZZ background")
}

#[derive(Default, PartialEq)]
struct Files {
    poster: Option<PathBuf>,
    video: Option<PathBuf>,
}

fn cache_dir() -> Result<PathBuf> {
    let root = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
        .context("No cache directory")?;
    Ok(root.join("zenless-launcher/artwork"))
}

fn load(refresh: bool, animate: bool, tx: &async_channel::Sender<Files>) -> Result<()> {
    let dir = cache_dir()?;
    let index = dir.join("current.json");
    let cached = fs::read(&index)
        .ok()
        .and_then(|data| serde_json::from_slice::<Background>(&data).ok());
    let mut files = Files::default();
    if let Some(old) = &cached {
        let path = old.background.path(&dir);
        if old.background.validate(&path, false).is_ok() {
            files.poster = Some(path);
            if animate && let Some(video) = &old.video {
                let path = video.path(&dir);
                if video.validate(&path, true).is_ok() {
                    files.video = Some(path);
                }
            }
        }
    }
    let mut poster = files.poster.clone();
    let video = files.video.clone();
    tx.send_blocking(files)?;
    if !refresh {
        return Ok(());
    }

    fs::create_dir_all(&dir)?;
    let client = Client::builder()
        .user_agent(concat!("zenless-launcher/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(90))
        .build()?;
    let new = latest(&client)?;
    let path = new.background.path(&dir);
    if poster.as_ref() != Some(&path) {
        poster = Some(new.background.fetch(&dir, false, &client)?);
        tx.send_blocking(Files {
            poster: poster.clone(),
            video: None,
        })?;
    }
    let mut tmp = NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut tmp, &new)?;
    tmp.persist(index)?;
    if let Some(old) = cached {
        for media in [Some(old.background), old.video].into_iter().flatten() {
            if media.url != new.background.url
                && new.video.as_ref().is_none_or(|v| v.url != media.url)
            {
                let _ = fs::remove_file(media.path(&dir));
            }
        }
    }
    let motion = new.video.filter(|v| animate && !v.url.is_empty());
    let next = match motion {
        Some(v) if video.as_ref() == Some(&v.path(&dir)) => video,
        Some(v) => Some(v.fetch(&dir, true, &client)?),
        None => None,
    };
    tx.send_blocking(Files {
        poster,
        video: next,
    })?;
    Ok(())
}

#[derive(Default)]
pub struct Artwork {
    files: Files,
    loading: bool,
    playing: Option<Task<()>>,
    frame: Option<Arc<RenderImage>>,
    pub message: Option<&'static str>,
}

impl Launcher {
    pub fn load_artwork(&mut self, cx: &mut Context<Self>) {
        if self.artwork.loading {
            return;
        }
        self.artwork.loading = true;
        self.artwork.message = None;
        let refresh = self.config.launcher.refresh_artwork;
        let animate = self.config.launcher.animate_artwork && !cx.reduce_motion();
        let (tx, rx) = async_channel::unbounded();
        let worker = cx
            .background_executor()
            .spawn(async move { load(refresh, animate, &tx) });
        cx.spawn(async move |view, cx| {
            while let Ok(files) = rx.recv().await {
                if view
                    .update(cx, |this, cx| {
                        if this.artwork.files != files {
                            this.stop_animation(cx);
                            this.artwork.files = files;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = worker.await;
            let _ = view.update(cx, |this, cx| {
                this.artwork.loading = false;
                if refresh != this.config.launcher.refresh_artwork
                    || animate != (this.config.launcher.animate_artwork && !cx.reduce_motion())
                {
                    this.load_artwork(cx);
                } else if let Err(error) = result {
                    eprintln!("Splash refresh failed: {error:#}");
                    this.artwork.message =
                        Some("Refresh failed. Keeping the last available artwork.");
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_animation(&mut self, cx: &mut Context<Self>) {
        self.artwork.playing = None;
        if let Some(old) = self.artwork.frame.take() {
            cx.drop_image(old, None);
        }
    }

    pub fn update_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Hidden windows may not render again until restored.
        if !window.is_visible() || !window.is_window_active() {
            self.stop_animation(cx);
        }
        cx.notify();
    }

    pub fn splash(&mut self, window: &Window, cx: &mut Context<Self>) -> (ImageSource, bool) {
        let animate = self.config.launcher.animate_artwork
            && !cx.reduce_motion()
            && self.page == Page::Home
            && window.is_window_active()
            && window.is_visible();
        if !animate {
            self.stop_animation(cx);
        } else if self.artwork.playing.is_none()
            && let Some(path) = self.artwork.files.video.clone()
        {
            let (tx, rx) = async_channel::bounded(1);
            thread::spawn(move || {
                if let Err(error) = stream(&path, &tx) {
                    eprintln!("Splash playback failed: {error:#}");
                }
            });
            self.artwork.playing = Some(cx.spawn(async move |view, cx| {
                while let Ok(frame) = rx.recv().await {
                    if view
                        .update(cx, |this, cx| {
                            if let Some(old) = this.artwork.frame.replace(frame) {
                                cx.drop_image(old, None);
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                let _ = view.update(cx, |this, cx| {
                    this.artwork.files.video = None;
                    this.artwork.message =
                        Some("Video unavailable. Install FFmpeg for animated backgrounds.");
                    this.stop_animation(cx);
                    cx.notify();
                });
            }));
        }
        let source = if let Some(frame) = &self.artwork.frame {
            ImageSource::from(frame.clone())
        } else if let Some(path) = &self.artwork.files.poster {
            ImageSource::from(path.as_path())
        } else {
            ImageSource::from("splash.webp")
        };
        (source, animate)
    }
}

/// Decode at display size, paced in real time. The bounded channel keeps at most one
/// frame waiting. Dropping the UI task closes it and the worker reaps `FFmpeg`.
fn stream(path: &Path, tx: &async_channel::Sender<Arc<RenderImage>>) -> Result<()> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "matroska",
            "-stream_loop",
            "-1",
            "-re",
            "-threads",
            "4",
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-dn",
            "-vf",
            "fps=30,scale=1280:720:force_original_aspect_ratio=increase,crop=1280:720",
            "-pix_fmt",
            "bgra",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let result = loop {
        let mut frame = image::RgbaImage::new(1280, 720);
        if let Err(error) = stdout.read_exact(&mut frame) {
            break Err(error.into());
        }
        let image = RenderImage::new([image::Frame::new(frame)]);
        if tx.send_blocking(Arc::new(image)).is_err() {
            break Ok(());
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}
