//! Proton forks offered for download, their GitHub releases, and where an installed build
//! came from (so it can be updated).
//!
//! The selection of forks and their release feeds follows the Steam Proton providers that
//! `ProtonPlus` offers. It compiles its list into the app (GPL-3.0), so there is no feed to
//! fetch; this is an independent list of the same public GitHub release sources.
use crate::proton;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, time::Duration};

pub struct Provider {
    /// Stable identifier written into install metadata.
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// GitHub `owner/name` that publishes the release archives.
    repo: &'static str,
    /// Earlier or mirrored repositories that other tools may have recorded.
    aliases: &'static [&'static str],
    /// Archive names without extension, most preferred first. `{tag}` is the release tag.
    /// A name with a CPU level (for example `x86_64_v3`) is skipped on CPUs without it.
    assets: &'static [&'static str],
    /// Tags containing one of these are not offered.
    skip_tags: &'static [&'static str],
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: "ge-proton",
        title: "GE-Proton",
        description: "Community build with extra game fixes and media codecs.",
        repo: "GloriousEggroll/proton-ge-custom",
        aliases: &[],
        assets: &["{tag}-x86_64", "{tag}"],
        skip_tags: &[],
    },
    Provider {
        id: "proton-cachyos",
        title: "Proton-CachyOS",
        description: "CachyOS build with performance patches.",
        repo: "CachyOS/proton-cachyos",
        aliases: &[],
        assets: &["proton-{tag}-x86_64_v3", "proton-{tag}-x86_64"],
        skip_tags: &[],
    },
    Provider {
        id: "dw-proton",
        title: "DW-Proton",
        description: "Dawn Winery's Proton build.",
        repo: "dawn-winery/dwproton-mirror",
        aliases: &["dawn-winery/dwproton"],
        assets: &["{tag}-x86_64"],
        skip_tags: &[],
    },
    Provider {
        id: "proton-wineland",
        title: "Proton-Wineland",
        description: "Native Wayland support and desktop integration work.",
        repo: "nanomatters/proton-salkim",
        aliases: &["nanomatters/proton-cachyos"],
        assets: &["proton-{tag}-x86_64_v3", "proton-{tag}-x86_64"],
        skip_tags: &["beta"],
    },
    Provider {
        id: "proton-em",
        title: "Proton-EM",
        description: "Development-focused build with HDR support.",
        repo: "BananaWorks07/Proton",
        aliases: &[],
        assets: &["proton-{tag}"],
        skip_tags: &[],
    },
    Provider {
        id: "proton-anime",
        title: "Proton-Anime",
        description: "GE-Proton fork for anime-styled games and their launchers.",
        repo: "MrLGamer/proton-anime",
        aliases: &[],
        assets: &["{tag}"],
        skip_tags: &[],
    },
    Provider {
        id: "proton-rtsp",
        title: "Proton-RTSP",
        description: "GE-Proton based build.",
        repo: "SpookySkeletons/proton-rtsp",
        aliases: &[],
        assets: &["{tag}"],
        skip_tags: &[],
    },
    Provider {
        id: "we-proton",
        title: "WE-Proton",
        description: "GE-Proton with DW-Proton patches, aimed at the WeGame client.",
        repo: "SHORiN-KiWATA/we-proton",
        aliases: &[],
        assets: &["{tag}"],
        skip_tags: &[],
    },
    Provider {
        id: "proton-hevc",
        title: "Proton-HEVC",
        description: "Experimental HEVC video decoding, written for ZZZ Cloud.",
        repo: "changeforan/zzz-cloud-hevc",
        aliases: &[],
        assets: &["{tag}"],
        skip_tags: &[],
    },
];

pub const ARCHIVES: &[&str] = &[".tar.gz", ".tgz", ".tar.xz", ".txz"];
/// Releases listed in the download catalog; older ones are kept for update checks.
pub const SHOWN_RELEASES: usize = 8;

#[derive(Clone, Debug)]
pub struct Release {
    pub id: u64,
    pub tag: String,
    /// Extra words from the release title, such as a maintainer warning.
    pub note: Option<String>,
    pub date: String,
    /// Publication time in Unix seconds (0 when unknown).
    pub published: i64,
    /// The build for this machine.
    pub asset: Asset,
    /// Every build this machine can run, most preferred first (CPU variants).
    pub assets: Vec<Asset>,
}

impl Release {
    /// The build matching an installed variant, so an update keeps the same CPU level.
    pub fn asset_for(&self, level: Option<u8>) -> &Asset {
        self.assets
            .iter()
            .find(|a| a.level == level)
            .unwrap_or(&self.asset)
    }
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub(crate) url: String,
    pub size: u64,
    /// GitHub's `algorithm:hex` digest, or a published checksum file to fetch.
    pub(crate) digest: Option<String>,
    pub(crate) checksum_url: Option<String>,
    /// CPU level the build needs, when it is not the baseline build.
    pub level: Option<u8>,
}

impl Asset {
    /// A single download outside the Proton catalog.
    pub fn direct(name: String, url: String, size: u64, digest: Option<String>) -> Self {
        Self {
            name,
            url,
            size,
            digest,
            checksum_url: None,
            level: None,
        }
    }

    /// The folder the archive unpacks to (every provider uses the archive name).
    pub fn folder(&self) -> &str {
        ARCHIVES
            .iter()
            .find_map(|ext| self.name.strip_suffix(ext))
            .unwrap_or(&self.name)
    }
}

#[derive(Deserialize)]
struct GhRelease {
    #[serde(default)]
    id: u64,
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

pub fn client(timeout: Duration) -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(concat!("zenless-launcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(timeout)
        .https_only(true)
        .build()?)
}

/// Stable releases that have a build for this machine, newest first.
pub fn releases(provider: &Provider) -> Result<Vec<Release>> {
    let url = format!(
        "https://api.github.com/repos/{}/releases?per_page=30",
        provider.repo
    );
    let response = client(Duration::from_secs(30))?
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .context("Cannot reach GitHub")?;
    let status = response.status();
    if status.as_u16() == 403 || status.as_u16() == 429 {
        let exhausted = response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|v| v == "0");
        ensure!(
            !exhausted,
            "GitHub's hourly request limit for this network is used up. Try again later."
        );
    }
    ensure!(status.is_success(), "GitHub answered {status}.");
    let list: Vec<GhRelease> = response
        .json()
        .context("GitHub sent an unexpected release list")?;
    Ok(pick(provider, list))
}

fn pick(provider: &Provider, list: Vec<GhRelease>) -> Vec<Release> {
    let mut out = Vec::new();
    for release in list {
        if release.draft
            || release.prerelease
            || provider
                .skip_tags
                .iter()
                .any(|s| release.tag_name.to_lowercase().contains(s))
        {
            continue;
        }
        let assets = choose_assets(provider, &release);
        let Some(asset) = assets.first().cloned() else {
            continue;
        };
        let note = release.name.as_deref().and_then(|name| {
            let extra = name
                .strip_prefix(release.tag_name.as_str())?
                .trim()
                .trim_start_matches("Released")
                .trim_start_matches([' ', '-', ':', '—'])
                .trim();
            (!extra.is_empty()).then(|| extra.to_owned())
        });
        let published = release.published_at.as_deref().unwrap_or_default();
        out.push(Release {
            id: release.id,
            date: published.get(..10).unwrap_or_default().to_owned(),
            published: unix_time(published).unwrap_or(0),
            tag: release.tag_name,
            note,
            asset,
            assets,
        });
    }
    out
}

fn choose_assets(provider: &Provider, release: &GhRelease) -> Vec<Asset> {
    let mut out = Vec::new();
    for template in provider.assets {
        let base = template.replace("{tag}", &release.tag_name);
        let level = proton::cpu_level(&base);
        if level.is_some_and(|l| !proton::cpu_supports(l)) {
            continue;
        }
        let Some(found) = release.assets.iter().find(|a| {
            ARCHIVES
                .iter()
                .any(|ext| a.name.strip_suffix(ext) == Some(base.as_str()))
        }) else {
            continue;
        };
        let checksum_url = release
            .assets
            .iter()
            .find(|a| {
                [".sha512sum", ".sha256sum"].iter().any(|ext| {
                    a.name == format!("{base}{ext}") || a.name == format!("{}{ext}", found.name)
                })
            })
            .map(|a| a.browser_download_url.clone());
        out.push(Asset {
            name: found.name.clone(),
            url: found.browser_download_url.clone(),
            size: found.size,
            digest: found.digest.clone(),
            checksum_url,
            level,
        });
    }
    out
}

/// `YYYY-MM-DDTHH:MM:SSZ` to Unix seconds.
fn unix_time(iso: &str) -> Option<i64> {
    let (date, time) = iso.split_once('T')?;
    let mut d = date.split('-').map(str::parse::<i64>);
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.trim_end_matches('Z').split(':').map(str::parse::<i64>);
    let (hh, mm) = (t.next()?.ok()?, t.next()?.ok()?);
    let ss = t.next().and_then(Result::ok).unwrap_or(0);
    // Days from the civil calendar (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3_600 + mm * 60 + ss)
}

/// Who installed a build, which decides how it is updated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    /// This launcher (metadata in [`METADATA`]).
    Launcher,
    /// `ProtonPlus` (metadata in `.protonplus`), kept in sync on update.
    ProtonPlus,
    /// No metadata, but the folder is exactly what this provider's archive unpacks to.
    Detected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The folder is named after one release. Updating installs the new release beside it.
    Versioned,
    /// A "Latest" folder that Steam knows by a fixed name. Updating replaces it in place.
    Latest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub provider: usize,
    pub tag: String,
    pub mode: Mode,
    pub manager: Manager,
    /// CPU level of the installed variant.
    pub level: Option<u8>,
}

impl Source {
    pub fn provider(&self) -> &'static Provider {
        &PROVIDERS[self.provider]
    }
}

pub const METADATA: &str = ".zenless-launcher.json";
pub const PROTONPLUS_METADATA: &str = ".protonplus";

/// What this launcher records inside a build it installed.
#[derive(Serialize, Deserialize)]
pub struct Installed {
    pub provider: String,
    pub tag: String,
    pub asset: String,
    #[serde(default)]
    pub latest: bool,
}

fn provider_by_repo(repo: &str) -> Option<usize> {
    PROVIDERS.iter().position(|p| {
        p.repo.eq_ignore_ascii_case(repo) || p.aliases.iter().any(|a| a.eq_ignore_ascii_case(repo))
    })
}

/// `https://api.github.com/repos/<owner>/<name>/releases` to `<owner>/<name>`.
fn repo_of(endpoint: &str) -> Option<String> {
    let rest = &endpoint[endpoint.find("/repos/")? + "/repos/".len()..];
    let mut parts = rest.split('/');
    Some(format!("{}/{}", parts.next()?, parts.next()?))
}

/// Find out which release a tool folder holds, from install metadata or its exact name.
pub fn source_of(dir: &Path, folder: &str, version: Option<&str>) -> Option<Source> {
    if let Some(installed) = fs::read(dir.join(METADATA))
        .ok()
        .and_then(|b| serde_json::from_slice::<Installed>(&b).ok())
        && let Some(provider) = PROVIDERS.iter().position(|p| p.id == installed.provider)
    {
        return Some(Source {
            provider,
            level: proton::cpu_level(&installed.asset),
            tag: installed.tag,
            mode: if installed.latest {
                Mode::Latest
            } else {
                Mode::Versioned
            },
            manager: Manager::Launcher,
        });
    }
    if let Some(meta) = fs::read(dir.join(PROTONPLUS_METADATA))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    {
        let text = |key: &str| meta.get(key).and_then(serde_json::Value::as_str);
        let provider = text("runner_endpoint")
            .and_then(repo_of)
            .and_then(|r| provider_by_repo(&r));
        if let (Some(provider), Some(tag)) = (provider, text("tag")) {
            return Some(Source {
                provider,
                tag: tag.to_owned(),
                mode: if text("install_mode") == Some("latest") {
                    Mode::Latest
                } else {
                    Mode::Versioned
                },
                manager: Manager::ProtonPlus,
                level: text("variant_id").and_then(proton::cpu_level),
            });
        }
    }
    let tag = version?;
    PROVIDERS.iter().enumerate().find_map(|(provider, p)| {
        p.assets
            .iter()
            .any(|t| t.replace("{tag}", tag) == folder)
            .then(|| Source {
                provider,
                tag: tag.to_owned(),
                mode: Mode::Versioned,
                manager: Manager::Detected,
                level: proton::cpu_level(folder),
            })
    })
}

/// The release to update to, if one is newer than what is installed. `built` is the
/// build time from the tool's `version` file, used when its tag is not in the list.
pub fn newer<'a>(
    source: &Source,
    built: Option<i64>,
    releases: &'a [Release],
) -> Option<&'a Release> {
    let latest = releases.first()?;
    match releases.iter().position(|r| r.tag == source.tag) {
        Some(0) => None,
        Some(_) => Some(latest),
        // Not a listed stable release: older than the list, or a newer preview build.
        None => match built {
            Some(built) if latest.published > 0 && built >= latest.published => None,
            _ => Some(latest),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gh(tag: &str, name: &str, pre: bool, assets: &[&str]) -> GhRelease {
        GhRelease {
            id: 1,
            tag_name: tag.into(),
            name: Some(name.into()),
            draft: false,
            prerelease: pre,
            published_at: Some("2026-12-14T19:26:15Z".into()),
            assets: assets
                .iter()
                .map(|a| GhAsset {
                    name: (*a).into(),
                    size: 1,
                    browser_download_url: format!("https://example.invalid/{a}"),
                    digest: Some("sha256:00".into()),
                })
                .collect(),
        }
    }

    #[test]
    fn picks_stable_x86_builds_and_keeps_warnings() {
        let ge = &PROVIDERS[0];
        let list = vec![
            gh(
                "GE-Proton11-20",
                "GE-Proton11-20",
                true,
                &["GE-Proton11-20-x86_64.tar.gz"],
            ),
            gh(
                "GE-Proton11-19",
                "GE-Proton11-19 Released",
                false,
                &[
                    "GE-Proton11-19-aarch64.tar.gz",
                    "GE-Proton11-19-x86_64.sha512sum",
                    "GE-Proton11-19-x86_64.tar.gz",
                ],
            ),
            gh(
                "GE-Proton11-18",
                "GE-Proton11-18 Released - bugged, do not use.",
                false,
                &["GE-Proton11-18-x86_64.tar.gz"],
            ),
            gh(
                "GE-Proton8-1",
                "GE-Proton8-1",
                false,
                &["GE-Proton8-1.tar.gz"],
            ),
        ];
        let picked = pick(ge, list);
        let tags: Vec<_> = picked.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(tags, ["GE-Proton11-19", "GE-Proton11-18", "GE-Proton8-1"]);
        assert_eq!(picked[0].asset.name, "GE-Proton11-19-x86_64.tar.gz");
        assert_eq!(picked[0].asset.folder(), "GE-Proton11-19-x86_64");
        assert!(picked[0].asset.checksum_url.is_some());
        assert_eq!(picked[0].note, None);
        assert_eq!(picked[1].note.as_deref(), Some("bugged, do not use."));
        assert_eq!(picked[2].asset.folder(), "GE-Proton8-1");
        assert_eq!(picked[0].date, "2026-12-14");
        assert_eq!(picked[0].published, 1_797_276_375);
    }

    #[test]
    fn cpu_specific_builds_follow_this_cpu() {
        let cachy = &PROVIDERS[1];
        let tag = "cachyos-11.0-20261204-slr";
        let list = vec![gh(
            tag,
            tag,
            false,
            &[
                "proton-cachyos-11.0-20261204-slr-arm64.tar.xz",
                "proton-cachyos-11.0-20261204-slr-x86_64-llvm.tar.xz",
                "proton-cachyos-11.0-20261204-slr-x86_64.tar.xz",
                "proton-cachyos-11.0-20261204-slr-x86_64_v3.tar.xz",
            ],
        )];
        let release = &pick(cachy, list)[0];
        let baseline = "proton-cachyos-11.0-20261204-slr-x86_64.tar.xz";
        if proton::cpu_supports(3) {
            assert_eq!(
                release.asset.name,
                "proton-cachyos-11.0-20261204-slr-x86_64_v3.tar.xz"
            );
            assert_eq!(release.asset.level, Some(3));
            // An installed baseline build stays baseline when updated.
            assert_eq!(release.asset_for(None).name, baseline);
        } else {
            assert_eq!(release.asset.name, baseline);
        }
    }

    #[test]
    fn dates_convert_to_unix_time() {
        assert_eq!(unix_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_time("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(unix_time("2026-12-14T19:26:15Z"), Some(1_797_276_375));
        assert_eq!(unix_time("yesterday"), None);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("zenless source {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sources_come_from_metadata_or_exact_folder_names() {
        let dir = scratch("protonplus");
        // Verbatim shape of a ProtonPlus "Latest" install, including its old repository name.
        fs::write(
            dir.join(PROTONPLUS_METADATA),
            r#"{"runner_endpoint":"https://api.github.com/repos/nanomatters/proton-cachyos/releases","runner_title":"Proton-Wineland","tag":"wineland-11.0-20261217","provider_id":"proton-cachyos-wineland","variant_id":"x86-64-v3","release_id":"486638267","install_mode":"latest"}"#,
        )
        .unwrap();
        let source = source_of(&dir, "Proton-Wineland Latest-x86_64_v3", None).unwrap();
        assert_eq!(source.provider().id, "proton-wineland");
        assert_eq!(source.mode, Mode::Latest);
        assert_eq!(source.manager, Manager::ProtonPlus);
        assert_eq!(source.level, Some(3));

        fs::write(
            dir.join(METADATA),
            r#"{"provider":"proton-em","tag":"EM-10.0-37-HDR","asset":"proton-EM-10.0-37-HDR.tar.xz"}"#,
        )
        .unwrap();
        let ours = source_of(&dir, "proton-EM-10.0-37-HDR", None).unwrap();
        assert_eq!(
            (ours.provider().id, ours.manager),
            ("proton-em", Manager::Launcher)
        );
        assert_eq!(ours.mode, Mode::Versioned);
        fs::remove_dir_all(&dir).unwrap();

        let plain = scratch("plain");
        let ge = source_of(&plain, "GE-Proton11-11-x86_64", Some("GE-Proton11-11")).unwrap();
        assert_eq!(
            (ge.provider().id, ge.manager),
            ("ge-proton", Manager::Detected)
        );
        assert!(source_of(&plain, "My Proton", Some("GE-Proton11-11")).is_none());
        fs::remove_dir_all(plain).unwrap();
    }

    fn release(tag: &str, published: i64) -> Release {
        let asset = Asset {
            name: format!("{tag}.tar.gz"),
            url: String::new(),
            size: 0,
            digest: None,
            checksum_url: None,
            level: None,
        };
        Release {
            id: 0,
            tag: tag.into(),
            note: None,
            date: String::new(),
            published,
            assets: vec![asset.clone()],
            asset,
        }
    }

    #[test]
    fn updates_are_offered_only_for_older_builds() {
        let list = [release("v3", 300), release("v2", 200)];
        let source = |tag: &str| Source {
            provider: 0,
            tag: tag.into(),
            mode: Mode::Versioned,
            manager: Manager::Detected,
            level: None,
        };
        assert!(newer(&source("v3"), None, &list).is_none());
        assert_eq!(newer(&source("v2"), None, &list).unwrap().tag, "v3");
        // Unlisted: older stable build, or a preview built after the latest release.
        assert_eq!(newer(&source("v1"), Some(100), &list).unwrap().tag, "v3");
        assert!(newer(&source("nightly"), Some(400), &list).is_none());
    }
}
