//! Deezer playlists, through the Deezer website's own API ("gw-light").
//!
//! Deezer's public API (api.deezer.com) is closing to apps without a key,
//! and no new keys are given out, so this uses the API deezer.com itself
//! runs on. A guest session opens public playlists and searches them; with
//! the user's `arl` cookie (their deezer.com sign-in) it opens their private
//! playlists and lists their own. The cookie stays on this computer, in the
//! system keychain (see [`crate::secrets`]), and is only sent to deezer.com;
//! `deezer.json` in the app data folder holds the account's display name.
//!
//! Deezer tracks come with their artist, title, album and length, so they
//! need no catalogue search: they are songs as they are.
use crate::meta::SongMeta;
use crate::secrets::{self, Stored};
use crate::youtube::PlaylistInfo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const GW: &str = "https://www.deezer.com/ajax/gw-light.php";
/// The cookie's name in the keychain.
const SECRET: &str = "deezer-arl";
/// Tracks read from a playlist at most.
const PLAYLIST_MAX: u32 = 500;
/// Sessions are renewed after this long (Deezer's tokens expire).
const SESSION_TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone)]
struct Session {
    /// The cookies to send back (the `arl`, if any, and the session's).
    cookie: String,
    /// The CSRF token every call needs.
    token: String,
    user_id: u64,
    user_name: String,
    loved_id: Option<String>,
    at: Instant,
}

/// The session in use, and whether it was opened with the account.
static SESSION: Mutex<Option<(Session, bool)>> = Mutex::new(None);

/// A Deezer playlist with its tracks, as songs.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub info: PlaylistInfo,
    pub tracks: Vec<SongMeta>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    name: String,
}

fn account_file(data: &Path) -> PathBuf {
    data.join("deezer.json")
}

/// The signed-in account's name, if any (without the keychain).
pub fn account(data: &Path) -> Option<String> {
    serde_json::from_slice::<Saved>(&std::fs::read(account_file(data)).ok()?).ok().map(|s| s.name)
}

pub fn forget(data: &Path) {
    let _ = std::fs::remove_file(account_file(data));
    secrets::app().delete(SECRET);
    *SESSION.lock().unwrap() = None;
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("Open Karaoke/", env!("CARGO_PKG_VERSION"), " (open-source karaoke)"))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .expect("http client")
}

/// An `arl` cookie: a long hexadecimal string.
fn valid_arl(arl: &str) -> bool {
    (100..=400).contains(&arl.len()) && arl.chars().all(|c| c.is_ascii_alphanumeric())
}

/// A Deezer error object ({} or [] when there is none) as text.
fn error_text(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) if !m.is_empty() => Some(m.iter().map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or_default())).collect::<Vec<_>>().join("; ")),
        Value::Array(a) if !a.is_empty() => Some(a.iter().map(|v| v.to_string()).collect::<Vec<_>>().join("; ")),
        _ => None,
    }
}

async fn post(cookie: &str, method: &str, token: &str, body: &Value) -> Result<(Value, Vec<String>), String> {
    let resp = client()
        .post(GW)
        .query(&[("method", method), ("input", "3"), ("api_version", "1.0"), ("api_token", token)])
        .header("Cookie", cookie)
        .json(body)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Couldn't reach Deezer: {e}"))?;
    let cookies = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok()?.split(';').next().map(str::to_string))
        .collect();
    let json = resp.json().await.map_err(|e| format!("Deezer sent something unexpected: {e}"))?;
    Ok((json, cookies))
}

/// Open a session, signed in with `arl` or as a guest.
async fn open(arl: Option<&str>) -> Result<Session, String> {
    let start = arl.map(|a| format!("arl={a}")).unwrap_or_default();
    let (v, cookies) = post(&start, "deezer.getUserData", "", &json!({})).await?;
    let r = &v["results"];
    let token = r["checkForm"].as_str().filter(|t| !t.is_empty()).ok_or("Deezer didn't open a session.")?;
    let user = &r["USER"];
    let mut jar: Vec<String> = arl.map(|a| vec![format!("arl={a}")]).unwrap_or_default();
    jar.extend(cookies.into_iter().filter(|c| !c.starts_with("arl=")));
    Ok(Session {
        cookie: jar.join("; "),
        token: token.to_string(),
        user_id: user["USER_ID"].as_u64().or_else(|| user["USER_ID"].as_str()?.parse().ok()).unwrap_or(0),
        user_name: user["BLOG_NAME"].as_str().unwrap_or_default().to_string(),
        loved_id: user["LOVEDTRACKS_ID"].as_str().filter(|s| !s.is_empty()).map(str::to_string).or_else(|| user["LOVEDTRACKS_ID"].as_u64().map(|n| n.to_string())),
        at: Instant::now(),
    })
}

/// The current session: with the account when one is set up.
async fn session(data: &Path) -> Result<Session, String> {
    let signed_in = account(data).is_some();
    if let Some((s, with)) = SESSION.lock().unwrap().clone() {
        if with == signed_in && s.at.elapsed() < SESSION_TTL {
            return Ok(s);
        }
    }
    let arl = if signed_in { tokio::task::spawn_blocking(|| secrets::app().get(SECRET)).await.ok().flatten() } else { None };
    let s = open(arl.as_deref()).await?;
    if arl.is_some() && s.user_id == 0 {
        return Err("Deezer no longer accepts your sign-in (the arl cookie has expired). Sign in again under Audio setup → Playlists.".into());
    }
    *SESSION.lock().unwrap() = Some((s.clone(), arl.is_some()));
    Ok(s)
}

/// Call a gw-light method, renewing the session once if its token expired.
async fn call(data: &Path, method: &str, body: Value) -> Result<Value, String> {
    for attempt in 0..2 {
        let s = session(data).await?;
        let (v, _) = post(&s.cookie, method, &s.token, &body).await?;
        match error_text(&v["error"]) {
            None => return Ok(v["results"].clone()),
            Some(e) if attempt == 0 && (e.contains("VALID_TOKEN_REQUIRED") || e.contains("NEED_USER_AUTH_REQUIRED")) => {
                *SESSION.lock().unwrap() = None;
            }
            Some(e) if e.contains("PERMISSION_ERROR") || e.contains("DATA_ERROR") => {
                return Err(if s.user_id == 0 {
                    "This playlist doesn't exist or is private. If it's yours, sign in to Deezer under Audio setup → Playlists to open it.".into()
                } else {
                    "This playlist doesn't exist, or it is private and not yours.".into()
                });
            }
            Some(e) => return Err(format!("Deezer said: {e}")),
        }
    }
    Err("Deezer keeps refusing the session.".into())
}

/// Check an `arl` cookie and keep it. Returns the account's name and where
/// the cookie was saved.
pub async fn sign_in(data: &Path, arl: &str) -> Result<(String, Stored), String> {
    let arl = arl.trim().trim_start_matches("arl=").trim().to_string();
    if !valid_arl(&arl) {
        return Err("That doesn't look like an arl cookie: it's a long string of letters and digits (about 190 characters).".into());
    }
    let s = open(Some(&arl)).await?;
    if s.user_id == 0 {
        return Err("Deezer didn't accept this arl cookie: it may have expired. Copy it again from a browser where you're signed in to deezer.com.".into());
    }
    let name = if s.user_name.is_empty() { format!("user {}", s.user_id) } else { s.user_name.clone() };
    let stored = tokio::task::spawn_blocking(move || secrets::app().set(SECRET, &arl)).await.map_err(|e| e.to_string())??;
    std::fs::create_dir_all(data).map_err(|e| e.to_string())?;
    std::fs::write(account_file(data), serde_json::to_vec(&Saved { name: name.clone() }).unwrap()).map_err(|e| e.to_string())?;
    *SESSION.lock().unwrap() = Some((s, true));
    Ok((name, stored))
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn picture(kind: &str, hash: &Value, size: u32) -> Option<String> {
    let h = hash.as_str().filter(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit()))?;
    Some(format!("https://cdn-images.dzcdn.net/images/{kind}/{h}/{size}x{size}-000000-80-0-0.jpg"))
}

fn playlist_info(p: &Value) -> Option<PlaylistInfo> {
    let id = text(&p["PLAYLIST_ID"]);
    if !valid_playlist_id(&id) {
        return None;
    }
    let kind = p["PICTURE_TYPE"].as_str().filter(|k| !k.is_empty()).unwrap_or("playlist");
    Some(PlaylistInfo {
        id,
        title: text(&p["TITLE"]),
        owner: text(&p["PARENT_USERNAME"]),
        count: text(&p["NB_SONG"]).parse().ok(),
        thumbnail: picture(kind, &p["PLAYLIST_PICTURE"], 250),
    })
}

/// A playlist track as a song, or None for other entries (episodes…).
fn song(t: &Value) -> Option<SongMeta> {
    if t["__TYPE__"].as_str().is_some_and(|k| k != "song") {
        return None;
    }
    let id = text(&t["SNG_ID"]);
    let title = text(&t["SNG_TITLE"]);
    let artist = text(&t["ART_NAME"]);
    if id.is_empty() || title.is_empty() || artist.is_empty() {
        return None;
    }
    let version = text(&t["VERSION"]);
    let year = text(&t["PHYSICAL_RELEASE_DATE"]);
    Some(SongMeta {
        id: format!("deezer:{id}"),
        title: if version.trim().is_empty() { title } else { format!("{title} {}", version.trim()) },
        artist,
        album: text(&t["ALB_TITLE"]),
        duration: text(&t["DURATION"]).parse().unwrap_or(0.0),
        artwork: picture("cover", &t["ALB_PICTURE"], 600),
        year: (year.len() >= 4).then(|| year[..4].to_string()),
        explicit: text(&t["EXPLICIT_LYRICS"]) == "1",
    })
}

/// Playlist ids are numbers.
pub fn valid_playlist_id(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

/// The playlist id in a deezer.com link ("…/fr/playlist/908622995?…").
fn id_in_url(url: &str) -> Option<String> {
    let rest = url.split("/playlist/").nth(1)?;
    let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    valid_playlist_id(&id).then_some(id)
}

/// Shared links (link.deezer.com/s/…, deezer.page.link/…) lead to the
/// playlist's page: follow them.
async fn resolve(link: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(link).map_err(|_| "That isn't a Deezer link.")?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https" || !matches!(host, "link.deezer.com" | "deezer.page.link" | "www.deezer.com" | "deezer.com") {
        return Err("That isn't a Deezer link.".into());
    }
    let resp = client().get(url).send().await.map_err(|e| format!("Couldn't reach Deezer: {e}"))?;
    let end = resp.url().as_str().to_string();
    // Some links land on a page that names the playlist instead.
    match id_in_url(&end) {
        Some(id) => Ok(id),
        None => {
            let body = resp.text().await.unwrap_or_default();
            id_in_url(&body).ok_or_else(|| "That Deezer link doesn't lead to a playlist.".into())
        }
    }
}

/// A playlist's tracks (the first [`PLAYLIST_MAX`]). `id`: a playlist id or
/// a shared link.
pub async fn playlist(data: &Path, id: &str) -> Result<Playlist, String> {
    let id = if valid_playlist_id(id) { id.to_string() } else { resolve(id).await? };
    let r = call(data, "deezer.pagePlaylist", json!({ "playlist_id": id, "lang": "en", "nb": PLAYLIST_MAX, "start": 0, "tab": 0, "tags": true, "header": true })).await?;
    let mut info = playlist_info(&r["DATA"]).ok_or("Deezer sent no playlist.")?;
    let tracks: Vec<SongMeta> = r["SONGS"]["data"].as_array().map(|a| a.as_slice()).unwrap_or_default().iter().filter_map(song).collect();
    if is_loved(data, &info.id).await {
        info.title = "Loved tracks".into();
    }
    info.count = Some(tracks.len() as u32);
    Ok(Playlist { info, tracks })
}

async fn is_loved(data: &Path, id: &str) -> bool {
    account(data).is_some() && session(data).await.ok().and_then(|s| s.loved_id).as_deref() == Some(id)
}

/// Search Deezer's public playlists.
pub async fn search(data: &Path, query: &str, limit: u32) -> Result<Vec<PlaylistInfo>, String> {
    let r = call(data, "search.music", json!({ "query": query, "filter": "ALL", "output": "PLAYLIST", "start": 0, "nb": limit.clamp(1, 30) })).await?;
    Ok(r["data"].as_array().map(|a| a.as_slice()).unwrap_or_default().iter().filter_map(playlist_info).collect())
}

/// The signed-in user's playlists, "Loved tracks" first.
pub async fn my_playlists(data: &Path) -> Result<Vec<PlaylistInfo>, String> {
    if account(data).is_none() {
        return Err("Sign in to Deezer first (Audio setup → Playlists).".into());
    }
    let s = session(data).await?;
    let r = call(data, "deezer.pageProfile", json!({ "user_id": s.user_id.to_string(), "tab": "playlists", "nb": 200 })).await?;
    let mut list: Vec<PlaylistInfo> = r["TAB"]["playlists"]["data"].as_array().map(|a| a.as_slice()).unwrap_or_default().iter().filter_map(playlist_info).collect();
    if let Some(loved) = &s.loved_id {
        match list.iter().position(|p| &p.id == loved) {
            Some(i) => {
                let mut p = list.remove(i);
                p.title = "Loved tracks".into();
                list.insert(0, p);
            }
            None => list.insert(0, PlaylistInfo { id: loved.clone(), title: "Loved tracks".into(), owner: s.user_name.clone(), count: None, thumbnail: None }),
        }
    }
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_links() {
        assert_eq!(id_in_url("https://www.deezer.com/fr/playlist/1109890291?utm_source=x").as_deref(), Some("1109890291"));
        assert_eq!(id_in_url("https://www.deezer.com/playlist/53362031").as_deref(), Some("53362031"));
        assert_eq!(id_in_url("https://www.deezer.com/fr/album/302127"), None);
        assert!(valid_playlist_id("1109890291") && !valid_playlist_id("12a") && !valid_playlist_id(""));
    }

    #[test]
    fn arl_shape() {
        assert!(valid_arl(&"a1".repeat(96)));
        assert!(!valid_arl("short"));
        assert!(!valid_arl(&format!("{}; sid=x", "a".repeat(190))));
    }

    #[test]
    fn tracks_become_songs() {
        let t = json!({ "SNG_ID": "3135556", "SNG_TITLE": "Harder, Better, Faster, Stronger", "VERSION": "(Remastered)", "ART_NAME": "Daft Punk",
            "ALB_TITLE": "Discovery", "ALB_PICTURE": "2e018122cb56986277102d2041a592c8", "DURATION": "224", "EXPLICIT_LYRICS": "0",
            "PHYSICAL_RELEASE_DATE": "2001-03-07", "__TYPE__": "song" });
        let s = song(&t).unwrap();
        assert_eq!(s.id, "deezer:3135556");
        assert_eq!(s.title, "Harder, Better, Faster, Stronger (Remastered)");
        assert_eq!((s.duration, s.year.as_deref(), s.explicit), (224.0, Some("2001"), false));
        assert!(s.artwork.unwrap().contains("/cover/2e018122cb56986277102d2041a592c8/600x600"));
        assert!(song(&json!({ "SNG_ID": "1", "SNG_TITLE": "Ep", "ART_NAME": "Pod", "__TYPE__": "episode" })).is_none());
    }

    #[test]
    fn errors() {
        assert_eq!(error_text(&json!([])), None);
        assert_eq!(error_text(&json!({})), None);
        assert!(error_text(&json!({ "VALID_TOKEN_REQUIRED": "Invalid CSRF token" })).unwrap().contains("VALID_TOKEN_REQUIRED"));
    }

    /// Against the real deezer.com, as a guest: `cargo test --lib -- --ignored deezer_live`.
    #[tokio::test]
    #[ignore]
    async fn deezer_live() {
        let dir = std::env::temp_dir().join("openkaraoke-deezer-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = playlist(&dir, "1109890291").await.unwrap();
        assert!(p.tracks.len() >= 50, "{} tracks", p.tracks.len());
        assert_eq!(p.info.owner, "Deezer Charts");
        let found = search(&dir, "karaoke party", 5).await.unwrap();
        assert!(!found.is_empty());
        assert!(playlist(&dir, "1").await.unwrap_err().contains("private"));
    }
}
