//! YouTube search and audio download through yt-dlp.

use crate::tools::{deno_path, ytdlp_path};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Video {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration: Option<f64>,
    pub views: Option<u64>,
}

pub fn command(tools: &Path) -> Command {
    let mut cmd = Command::new(ytdlp_path(tools));
    cmd.arg("--ignore-config").arg("--no-warnings");
    let deno = deno_path(tools);
    if deno.is_file() {
        cmd.arg("--js-runtimes").arg(format!("deno:{}", deno.display()));
    }
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: don't flash a console for every search.
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn friendly_error(stderr: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.contains("ERROR"))
        .or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("unknown error")
        .trim()
        .trim_start_matches("ERROR:")
        .trim();
    if line.contains("Sign in to confirm") {
        "YouTube is rate-limiting this network. Wait a few minutes and try again.".into()
    } else if line.contains("Private video") || line.contains("unavailable") {
        "That video is unavailable. Pick another source.".into()
    } else {
        line.to_string()
    }
}

pub async fn search(tools: &Path, query: &str, limit: u32) -> Result<Vec<Video>, String> {
    let out = command(tools)
        .args(["--flat-playlist", "--dump-single-json", "--skip-download"])
        .arg(format!("ytsearch{}:{}", limit.clamp(1, 30), query))
        .output()
        .await
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    if !out.status.success() {
        return Err(friendly_error(&String::from_utf8_lossy(&out.stderr)));
    }
    let json: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let entries = json["entries"].as_array().cloned().unwrap_or_default();
    Ok(entries
        .into_iter()
        .filter_map(|e| {
            let id = e["id"].as_str()?.to_string();
            // Skip channels/playlists that occasionally show up in results.
            if id.len() != 11 {
                return None;
            }
            Some(Video {
                id,
                title: e["title"].as_str().unwrap_or_default().to_string(),
                channel: e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or_default().to_string(),
                duration: e["duration"].as_f64(),
                views: e["view_count"].as_u64(),
            })
        })
        .collect())
}

/// A YouTube playlist, as found by a search or opened from a link.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistInfo {
    pub id: String,
    pub title: String,
    pub owner: String,
    /// Number of videos (not given in search results).
    pub count: Option<u32>,
    pub thumbnail: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub info: PlaylistInfo,
    pub videos: Vec<Video>,
}

/// Videos read from a playlist at most (mixes never end).
const PLAYLIST_MAX: u32 = 200;

/// Playlist ids: PL…, OL…, RD… (mixes), UU… (uploads)… letters, digits, - and _.
/// Also "LL" (Liked videos) and "WL" (Watch later), with a YouTube account.
pub fn valid_playlist_id(id: &str) -> bool {
    id == "LL" || id == "WL" || ((10..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

// ------------------------------------------------------------- account --

/// The browser whose YouTube sign-in opens the user's own (private)
/// playlists. yt-dlp reads its cookies each time; the app never stores
/// them, and only playlists are read signed in (downloads stay signed out).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Browser {
    Firefox,
    Chrome,
    Edge,
    Brave,
    Safari,
}

impl Browser {
    fn arg(self) -> &'static str {
        match self {
            Browser::Firefox => "firefox",
            Browser::Chrome => "chrome",
            Browser::Edge => "edge",
            Browser::Brave => "brave",
            Browser::Safari => "safari",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Browser::Firefox => "Firefox",
            Browser::Chrome => "Chrome",
            Browser::Edge => "Edge",
            Browser::Brave => "Brave",
            Browser::Safari => "Safari",
        }
    }
}

/// The account setting, in the app data folder.
const ACCOUNT_FILE: &str = "youtube-account.json";

#[derive(Serialize, Deserialize, Default)]
struct AccountFile {
    browser: Option<Browser>,
}

pub fn account(data: &Path) -> Option<Browser> {
    std::fs::read(data.join(ACCOUNT_FILE)).ok().and_then(|b| serde_json::from_slice::<AccountFile>(&b).ok()).and_then(|a| a.browser)
}

pub fn set_account(data: &Path, browser: Option<Browser>) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(&AccountFile { browser }).map_err(|e| e.to_string())?;
    std::fs::write(data.join(ACCOUNT_FILE), json).map_err(|e| e.to_string())
}

/// A clear message for the ways reading a browser's sign-in fails.
fn account_error(stderr: &str, browser: Browser) -> Option<String> {
    let b = browser.name();
    if stderr.contains("Failed to decrypt with DPAPI") {
        Some(format!("{b} encrypts its cookies on Windows so that other apps can't read them. Use Firefox instead: sign in to YouTube there, then pick Firefox."))
    } else if stderr.contains("Could not copy") && stderr.contains("cookie database") {
        Some(format!("{b} is open and keeps its cookies locked. Close {b} and try again, or use Firefox."))
    } else if stderr.contains("could not find") && stderr.contains("cookies database") {
        Some(format!("{b} isn't set up for this user on this computer (no browser profile found)."))
    } else if stderr.contains("401") || stderr.contains("Unauthorized") || stderr.contains("requires authentication") || stderr.contains("login required") {
        Some(format!("YouTube doesn't see you signed in in {b}. Sign in to YouTube in {b}, then try again."))
    } else if stderr.contains("Operation not permitted") && browser == Browser::Safari {
        Some("macOS keeps Safari's cookies private: give Open Karaoke Full Disk Access in System Settings, or use Firefox.".into())
    } else {
        None
    }
}

/// The signed-in user's playlists (with Liked videos and Watch later).
pub async fn my_playlists(tools: &Path, browser: Browser) -> Result<Vec<PlaylistInfo>, String> {
    let out = command(tools)
        .args(["--flat-playlist", "--dump-single-json", "--skip-download"])
        .args(["--cookies-from-browser", browser.arg()])
        .arg("https://www.youtube.com/feed/playlists")
        .output()
        .await
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(account_error(&err, browser).unwrap_or_else(|| friendly_error(&err)));
    }
    let json: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let mut list: Vec<PlaylistInfo> = json["entries"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            let id = e["id"].as_str()?;
            if !valid_playlist_id(id) || id.len() == 11 {
                return None;
            }
            Some(PlaylistInfo {
                id: id.to_string(),
                title: e["title"].as_str().unwrap_or_default().to_string(),
                owner: e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or_default().to_string(),
                count: e["playlist_count"].as_u64().map(|n| n as u32),
                thumbnail: best_thumbnail(e),
            })
        })
        .collect();
    // Liked videos and Watch later after the user's own playlists.
    list.sort_by_key(|p| p.id == "LL" || p.id == "WL");
    Ok(list)
}

fn best_thumbnail(v: &Value) -> Option<String> {
    v["thumbnails"].as_array()?.iter().filter_map(|t| t["url"].as_str()).next_back().map(str::to_string)
}

/// Search YouTube for playlists.
pub async fn playlist_search(tools: &Path, query: &str, limit: u32) -> Result<Vec<PlaylistInfo>, String> {
    // YouTube's own search page with its "Playlists" filter (sp=EgIQAw==).
    let mut url = reqwest::Url::parse("https://www.youtube.com/results").expect("static url");
    url.query_pairs_mut().append_pair("search_query", query).append_pair("sp", "EgIQAw==");
    let out = command(tools)
        .args(["--flat-playlist", "--dump-single-json", "--skip-download"])
        .args(["--playlist-end", &limit.clamp(1, 30).to_string()])
        .arg(url.as_str())
        .output()
        .await
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    if !out.status.success() {
        return Err(friendly_error(&String::from_utf8_lossy(&out.stderr)));
    }
    let json: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    Ok(json["entries"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            let id = e["id"].as_str()?;
            if !valid_playlist_id(id) || id.len() == 11 {
                return None; // a video or channel slipped in
            }
            Some(PlaylistInfo {
                id: id.to_string(),
                title: e["title"].as_str().unwrap_or_default().to_string(),
                owner: e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or_default().to_string(),
                count: e["playlist_count"].as_u64().map(|n| n as u32),
                thumbnail: best_thumbnail(e),
            })
        })
        .collect())
}

/// A playlist's videos (the first [`PLAYLIST_MAX`]). With `account`, opened
/// signed in, so the user's private playlists open too.
pub async fn playlist(tools: &Path, id: &str, account: Option<Browser>) -> Result<Playlist, String> {
    if !valid_playlist_id(id) {
        return Err("That isn't a YouTube playlist link.".into());
    }
    let mut cmd = command(tools);
    cmd.args(["--flat-playlist", "--dump-single-json", "--skip-download"]).args(["--playlist-end", &PLAYLIST_MAX.to_string()]);
    if let Some(b) = account {
        cmd.args(["--cookies-from-browser", b.arg()]);
    }
    let out = cmd
        .arg(format!("https://www.youtube.com/playlist?list={id}"))
        .output()
        .await
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if let Some(msg) = account.and_then(|b| account_error(&err, b)) {
            return Err(msg);
        }
        if err.contains("does not exist") || err.contains("private") || err.contains("401") {
            return Err(match account {
                Some(b) => format!("This playlist doesn't exist, or it is private and not one of the {} account's.", b.name()),
                None => "This playlist doesn't exist or is private. If it's yours, pick your browser under YouTube account to open it.".into(),
            });
        }
        return Err(friendly_error(&err));
    }
    let json: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let videos: Vec<Video> = json["entries"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|e| {
            let vid = e["id"].as_str()?;
            let title = e["title"].as_str().unwrap_or_default();
            // Deleted and private videos stay in playlists as placeholders.
            if vid.len() != 11 || title.is_empty() || title == "[Deleted video]" || title == "[Private video]" {
                return None;
            }
            Some(Video {
                id: vid.to_string(),
                title: title.to_string(),
                channel: e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or_default().to_string(),
                duration: e["duration"].as_f64(),
                views: e["view_count"].as_u64(),
            })
        })
        .collect();
    let info = PlaylistInfo {
        id: id.to_string(),
        title: json["title"].as_str().unwrap_or("YouTube playlist").to_string(),
        owner: json["channel"].as_str().or(json["uploader"].as_str()).unwrap_or_default().to_string(),
        count: Some(videos.len() as u32),
        thumbnail: best_thumbnail(&json),
    };
    Ok(Playlist { info, videos })
}

fn cached(cache: &Path, id: &str) -> Option<PathBuf> {
    let rd = std::fs::read_dir(cache).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        let stem_ok = p.file_stem().and_then(|s| s.to_str()) == Some(id);
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
        if stem_ok && matches!(ext, "m4a" | "mp4" | "mp3" | "webm" | "ogg" | "opus" | "aac") {
            return Some(p);
        }
    }
    None
}

#[derive(Serialize, Clone)]
struct DownloadProgress<'a> {
    id: &'a str,
    fraction: f64,
}

/// Download the audio of a video into `cache` and return its path.
pub async fn download(app: &AppHandle, tools: &Path, cache: &Path, id: &str) -> Result<PathBuf, String> {
    if id.len() != 11 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Invalid video id".into());
    }
    if let Some(p) = cached(cache, id) {
        return Ok(p);
    }
    tokio::fs::create_dir_all(cache).await.map_err(|e| e.to_string())?;
    let template = cache.join("%(id)s.%(ext)s");
    let mut child = command(tools)
        // AAC first: it decodes everywhere without extra codecs.
        .args(["-f", "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/140/bestaudio[ext=mp3]/bestaudio"])
        .args(["--no-playlist", "--newline", "--progress"])
        .args(["--progress-template", "download:ENC %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s"])
        .args(["--print", "after_move:ENCFILE %(filepath)s"])
        .arg("-o")
        .arg(&template)
        .arg(format!("https://www.youtube.com/watch?v={id}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let err_task = tokio::spawn(async move {
        let mut s = String::new();
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            s.push_str(&l);
            s.push('\n');
        }
        s
    });
    let mut lines = BufReader::new(stdout).lines();
    let mut file: Option<PathBuf> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(rest) = line.strip_prefix("ENCFILE ") {
            file = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.trim().strip_prefix("ENC ") {
            let nums: Vec<f64> = rest.split_whitespace().map(|s| s.parse().unwrap_or(f64::NAN)).collect();
            if nums.len() == 3 {
                let total = if nums[1].is_finite() { nums[1] } else { nums[2] };
                if total.is_finite() && total > 0.0 && nums[0].is_finite() {
                    let _ = app.emit("download://progress", DownloadProgress { id, fraction: (nums[0] / total).min(1.0) });
                }
            }
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    let stderr = err_task.await.unwrap_or_default();
    if !status.success() {
        return Err(friendly_error(&stderr));
    }
    file.filter(|f| f.is_file())
        .or_else(|| cached(cache, id))
        .ok_or_else(|| "yt-dlp finished but no audio file was produced".into())
}

/// Keep the cache from growing without bound (oldest files go first).
pub fn prune_cache(cache: &Path, max_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(cache) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let t = m.accessed().or_else(|_| m.modified()).ok()?;
            m.is_file().then(|| (t, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{account_error, valid_playlist_id, Browser};

    #[test]
    fn account_errors() {
        let dpapi = "ERROR: Failed to decrypt with DPAPI. See  https://github.com/yt-dlp/yt-dlp/issues/10927  for more info";
        assert!(account_error(dpapi, Browser::Chrome).unwrap().contains("Use Firefox"));
        let locked = "ERROR: Could not copy Chrome cookie database. See  https://github.com/yt-dlp/yt-dlp/issues/7271  for more info";
        assert!(account_error(locked, Browser::Edge).unwrap().starts_with("Edge is open"));
        let signed_out = "ERROR: [youtube:tab] playlists: Unable to download API page: HTTP Error 401: Unauthorized";
        assert!(account_error(signed_out, Browser::Firefox).unwrap().contains("signed in in Firefox"));
        assert_eq!(account_error("ERROR: something else", Browser::Firefox), None);
    }

    #[test]
    fn playlist_ids() {
        assert!(valid_playlist_id("LL") && valid_playlist_id("WL"));
        assert!(!valid_playlist_id("XX"));
        assert!(valid_playlist_id("PLpRfiUwzA41BvosYGpHXvX3EDI9YUb5JV"));
        assert!(valid_playlist_id("OLAK5uy_kBx7wVhrQ6NWW1nlNJLs6Bmc9Q8zUC4ig"));
        assert!(!valid_playlist_id("short"));
        assert!(!valid_playlist_id("PLabc&list=x--y"));
        assert!(!valid_playlist_id("--flat-playlist evil"));
        assert!(!valid_playlist_id(&"P".repeat(65)));
    }
}