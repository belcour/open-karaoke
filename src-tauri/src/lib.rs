pub mod audio;
mod deezer;
mod meta;
mod secrets;
mod tools;
mod usdb;
mod youtube;

use audio::analysis::{self, KeyEstimate};
use audio::engine::{self, AudioStatus, Buf, DeviceChoice, DeviceList, Engine, MicRef, Track};
use audio::separate::{Accel, GpuCheck, Growing, GrowingWriter, Separator, MODEL, MODEL_RATE};
use ringbuf::traits::Consumer;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

struct Dirs {
    /// App data (settings that live outside the web view, e.g. the USDB login).
    data: PathBuf,
    tools: PathBuf,
    cache: PathBuf,
    /// Separated instrumental/vocal stems, so repeat songs start instantly.
    stems: PathBuf,
    recordings: PathBuf,
}

#[derive(Default)]
struct Song {
    /// The original recording the song is built from.
    source: Option<PathBuf>,
    /// YouTube id of `source`; names its cached stems.
    source_id: Option<String>,
    /// Decoded, untransformed audio at `sr` (None while separating).
    inst: Option<Arc<Vec<f32>>>,
    /// The isolated original vocal, used as a guide.
    guide: Option<Arc<Vec<f32>>>,
    key: Option<KeyEstimate>,
    semitones: f32,
    tempo: f32,
    sr: u32,
    vocal_removed: bool,
    /// Length in frames while the separator is still running.
    separating: Option<u64>,
    /// The UI's id for the separation that built this song.
    job: u32,
}

struct AppState {
    engine: Arc<Engine>,
    dirs: Dirs,
    song: Mutex<Song>,
    /// Bumped whenever the loaded audio changes; stale background work is dropped.
    generation: Arc<AtomicU32>,
    /// The AI model, loaded once and reused for every song (with the
    /// setting it was loaded for).
    separator: Arc<Mutex<Option<(Accel, bool, Separator)>>>,
    /// Where separation runs: auto, GPU or CPU (saved in `separation.json`).
    accel: Mutex<Accel>,
    /// The separation feeding the loaded song. Only one separation runs at a
    /// time, so two copies of the model never compete for memory or CPU.
    worker: Mutex<Option<Worker>>,
    /// A separation that only fills the stem cache: a song the user left
    /// before it finished, or one prepared ahead of time from the main page.
    background: Mutex<Option<Worker>>,
    /// Set while singing (stage / Voice Lab): background work waits so it
    /// never competes with the real-time audio.
    bg_paused: AtomicBool,
    app: AppHandle,
    /// Bumped per loaded track; stale melody analysis stops.
    ref_gen: AtomicU32,
    /// The melody of the loaded track, as analysed so far.
    reference: Mutex<RefUpdate>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct RefUpdate {
    notes: Vec<audio::reference::Note>,
    /// The whole song has been analysed.
    complete: bool,
}

/// Pitch-track the loaded track's guide vocal into note bars, in the
/// background, streaming results as "reference://notes". Call whenever the
/// engine gets a new track (new song, key/tempo change).
fn start_reference(state: &AppState) {
    let id = state.ref_gen.fetch_add(1, Relaxed) + 1;
    let app = state.app.clone();
    let publish = move |state: &AppState, update: RefUpdate| {
        *state.reference.lock().unwrap() = update.clone();
        let _ = state.app.emit("reference://notes", update);
    };
    let track = state.engine.current_track();
    // The basic remover's "guide" is the full mix, not a voice.
    let vocal_removed = state.song.lock().unwrap().vocal_removed;
    let Some(guide) = track.as_ref().and_then(|t| t.guide.clone()).filter(|_| !vocal_removed) else {
        publish(state, RefUpdate { notes: Vec::new(), complete: true });
        return;
    };
    let sr = state.engine.sample_rate();
    let offset = track.map(|t| t.guide_offset).unwrap_or(0) as f32 / sr as f32;
    // A complete vocal is analysed in a second or two: publish once, so the
    // previous bars (same song before a key change, or before separation
    // finished) are replaced in one step. A growing one streams as it fills.
    let streaming = matches!(guide, Buf::Growing(_));
    if streaming {
        publish(state, RefUpdate::default());
    }
    let _ = std::thread::Builder::new().name("reference-melody".into()).spawn(move || {
        let state = app.state::<AppState>();
        let mut a = audio::reference::Analyzer::new(sr);
        let mut last_emit = Instant::now();
        let mut emitted = 0usize;
        loop {
            if state.ref_gen.load(Relaxed) != id {
                return;
            }
            let ready = guide.ready();
            let start = a.consumed * 2;
            // Ten seconds per step, so early notes show up quickly.
            let upto = ready.len().min(start + sr as usize * 20);
            let progressed = upto > start;
            if progressed {
                a.feed(&ready[start..upto]);
            }
            let complete = a.consumed * 2 >= guide.total_samples();
            let due = complete || (streaming && a.consumed > emitted && (!progressed || last_emit.elapsed() > Duration::from_millis(800)));
            if due {
                if state.ref_gen.load(Relaxed) != id {
                    return;
                }
                publish(&state, RefUpdate { notes: a.notes(offset), complete });
                last_emit = Instant::now();
                emitted = a.consumed;
            }
            if complete {
                return;
            }
            if !progressed {
                // Still separating: wait for more of the vocal.
                std::thread::sleep(Duration::from_millis(400));
            }
        }
    });
}

/// The loaded track's melody as analysed so far.
#[tauri::command]
fn reference_notes(state: State<'_, AppState>) -> RefUpdate {
    state.reference.lock().unwrap().clone()
}

/// Lets the app steer a separation thread between model chunks.
struct JobCtl {
    /// Source id; names the cached stems.
    id: String,
    cancel: AtomicBool,
    /// No longer feeding playback: only the cache is written, and the job
    /// pauses with `bg_paused`.
    detached: AtomicBool,
    /// The next song of a team battle, prepared while the current one is
    /// sung: it doesn't pause, and runs on few CPU threads.
    lookahead: AtomicBool,
}

/// CPU threads for a song prepared ahead while someone sings.
const LOOKAHEAD_THREADS: usize = 2;

struct Worker {
    handle: std::thread::JoinHandle<()>,
    ctl: Arc<JobCtl>,
}

impl Worker {
    fn running(slot: &Mutex<Option<Worker>>) -> bool {
        slot.lock().unwrap().as_ref().is_some_and(|w| !w.handle.is_finished())
    }

    /// Cancel and wait (at most one model chunk), so the model is free again.
    async fn stop(slot: &Mutex<Option<Worker>>) {
        let w = slot.lock().unwrap().take();
        if let Some(w) = w {
            w.ctl.cancel.store(true, Relaxed);
            let _ = blocking(move || w.handle.join()).await;
        }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct StemsProgress {
    id: String,
    fraction: f64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct StemsEvent {
    id: String,
    message: Option<String>,
}

type Res<T> = Result<T, String>;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SongInfo {
    duration: f64,
    source_duration: f64,
    key: Option<KeyEstimate>,
    semitones: f32,
    tempo: f32,
    has_guide: bool,
    separating: bool,
    vocal_removed: bool,
}

fn info(song: &Song) -> SongInfo {
    let frames = song
        .inst
        .as_ref()
        .map(|a| (a.len() / 2) as u64)
        .or(song.separating)
        .unwrap_or(0) as f64;
    let sr = song.sr.max(1) as f64;
    SongInfo {
        duration: frames / sr / song.tempo as f64,
        source_duration: frames / sr,
        key: song.key,
        semitones: song.semitones,
        tempo: song.tempo,
        has_guide: song.guide.is_some() || song.separating.is_some(),
        separating: song.separating.is_some(),
        vocal_removed: song.vocal_removed,
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())
}

/// Render the current song with its key/tempo settings and hand it to the
/// engine, keeping the musical position.
async fn apply_track(state: &AppState) -> Res<SongInfo> {
    let gen = state.generation.load(Relaxed);
    let (inst, guide, semis, tempo, sr) = {
        let s = state.song.lock().unwrap();
        if s.separating.is_some() {
            return Err("Key and tempo changes unlock once the vocals are separated.".into());
        }
        let Some(inst) = s.inst.clone() else { return Err("No song loaded".into()) };
        (inst, s.guide.clone(), s.semitones, s.tempo, s.sr)
    };
    let old_tempo = {
        let t = state.engine.current_track();
        let frames = t.map(|t| t.frames()).unwrap_or(0) as f64;
        if frames > 0.0 {
            (inst.len() / 2) as f64 / frames
        } else {
            1.0
        }
    };
    let source_pos = state.engine.shared.position.load(Relaxed) as f64 * old_tempo;

    let (audio, guide) = blocking(move || {
        std::thread::scope(|sc| {
            let g = guide.as_ref().map(|g| sc.spawn(|| audio::stretch::render(g, sr, semis, tempo)));
            let a = audio::stretch::render(&inst, sr, semis, tempo);
            (a, g.map(|h| h.join().unwrap()))
        })
    })
    .await?;
    if state.generation.load(Relaxed) != gen {
        return Err("superseded".into());
    }
    let track = Track {
        audio: Buf::Full(Arc::new(audio)),
        guide: guide.map(|g| Buf::Full(Arc::new(g))),
        guide_offset: 0,
    };
    let pos = (source_pos / tempo as f64) as u64;
    state.engine.set_track(Some(Arc::new(track)), pos);
    start_reference(state);
    Ok(info(&state.song.lock().unwrap()))
}

// ---------------------------------------------------------------- setup --

#[tauri::command]
fn tools_status(state: State<'_, AppState>) -> tools::ToolStatus {
    tools::status(&state.dirs.tools)
}

#[tauri::command]
async fn tools_install(app: AppHandle, state: State<'_, AppState>) -> Res<tools::ToolStatus> {
    let status = tools::install(&app, &state.dirs.tools).await?;
    // The model is here now: test the GPU before the first song needs it.
    spawn_gpu_check(&state.dirs, *state.accel.lock().unwrap());
    Ok(status)
}

/// Run the one-time GPU check in the background if it hasn't run for this
/// model yet, so Auto mode doesn't make the first song wait for it.
fn spawn_gpu_check(dirs: &Dirs, accel: Accel) {
    if !audio::separate::AVAILABLE || audio::separate::GPU_BACKEND.is_none() || accel != Accel::Auto {
        return;
    }
    let model = tools::model_path(&dirs.tools);
    let checks = dirs.data.join(GPU_CHECKS);
    let done = audio::separate::load_checks(&checks).iter().any(|c| c.model == MODEL.file && Some(c.backend.as_str()) == audio::separate::GPU_BACKEND);
    if !model.is_file() || done {
        return;
    }
    let _ = std::thread::Builder::new().name("gpu-check".into()).spawn(move || {
        let _ = audio::separate::gpu_check(&model, MODEL.config, &checks, false);
    });
}

// ------------------------------------------------------------- catalogue --

#[tauri::command]
async fn search_songs(query: String, catalogue: Option<meta::Catalogue>) -> Res<Vec<meta::SongMeta>> {
    meta::search_songs(query.trim(), catalogue).await
}

#[tauri::command]
async fn get_lyrics(artist: String, title: String, album: String, duration: f64) -> Res<meta::Lyrics> {
    meta::lyrics(&artist, &title, &album, duration).await
}

/// The USDB account's user name, if one is set up.
#[tauri::command]
fn usdb_account(state: State<'_, AppState>) -> Option<String> {
    usdb::account(&state.dirs.data)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SignedIn {
    user: String,
    /// Where the password was saved.
    stored: secrets::Stored,
}

#[tauri::command]
async fn usdb_sign_in(state: State<'_, AppState>, user: String, pass: String) -> Res<SignedIn> {
    let (user, stored) = usdb::sign_in(&state.dirs.data, &user, &pass).await?;
    Ok(SignedIn { user, stored })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SecretsInfo {
    /// Secrets go to the system keychain (else to a file in the app's data folder).
    keychain: bool,
    /// What the user knows the keychain as.
    name: &'static str,
}

/// Where passwords are kept on this computer.
#[tauri::command]
async fn secrets_info() -> Res<SecretsInfo> {
    let keychain = blocking(|| secrets::app().keychain_works()).await?;
    let name = if cfg!(windows) {
        "Windows Credential Manager"
    } else if cfg!(target_os = "macos") {
        "the macOS Keychain"
    } else {
        "your system keyring"
    };
    Ok(SecretsInfo { keychain, name })
}

#[tauri::command]
fn usdb_sign_out(state: State<'_, AppState>) {
    usdb::forget(&state.dirs.data);
}

/// The UltraStar file for a song (lyrics + notes), if USDB has one.
#[tauri::command]
async fn usdb_find(state: State<'_, AppState>, artist: String, title: String, refresh: bool) -> Res<Option<usdb::UsdbSong>> {
    let data = state.dirs.data.clone();
    usdb::find_cached(&data, &artist, &title, refresh).await
}

#[tauri::command]
async fn yt_search(state: State<'_, AppState>, query: String, limit: u32) -> Res<Vec<youtube::Video>> {
    youtube::search(&state.dirs.tools, &query, limit).await
}

#[tauri::command]
async fn yt_playlist_search(state: State<'_, AppState>, query: String, limit: u32) -> Res<Vec<youtube::PlaylistInfo>> {
    youtube::playlist_search(&state.dirs.tools, &query, limit).await
}

#[tauri::command]
async fn yt_playlist(state: State<'_, AppState>, id: String) -> Res<youtube::Playlist> {
    youtube::playlist(&state.dirs.tools, &id, youtube::account(&state.dirs.data)).await
}

/// The browser whose YouTube sign-in is used for playlists, if any.
#[tauri::command]
fn yt_account(state: State<'_, AppState>) -> Option<youtube::Browser> {
    youtube::account(&state.dirs.data)
}

#[tauri::command]
fn yt_set_account(state: State<'_, AppState>, browser: Option<youtube::Browser>) -> Res<()> {
    youtube::set_account(&state.dirs.data, browser)
}

/// The Deezer account's name, if one is signed in.
#[tauri::command]
fn deezer_account(state: State<'_, AppState>) -> Option<String> {
    deezer::account(&state.dirs.data)
}

/// Sign in with the `arl` cookie of a deezer.com session.
#[tauri::command]
async fn deezer_sign_in(state: State<'_, AppState>, arl: String) -> Res<SignedIn> {
    let (user, stored) = deezer::sign_in(&state.dirs.data, &arl).await?;
    Ok(SignedIn { user, stored })
}

#[tauri::command]
fn deezer_sign_out(state: State<'_, AppState>) {
    deezer::forget(&state.dirs.data);
}

#[tauri::command]
async fn deezer_playlist_search(state: State<'_, AppState>, query: String, limit: u32) -> Res<Vec<youtube::PlaylistInfo>> {
    deezer::search(&state.dirs.data, query.trim(), limit).await
}

/// A Deezer playlist (id or shared link) with its tracks.
#[tauri::command]
async fn deezer_playlist(state: State<'_, AppState>, id: String) -> Res<deezer::Playlist> {
    deezer::playlist(&state.dirs.data, id.trim()).await
}

#[tauri::command]
async fn deezer_my_playlists(state: State<'_, AppState>) -> Res<Vec<youtube::PlaylistInfo>> {
    deezer::my_playlists(&state.dirs.data).await
}

/// The signed-in user's playlists (`browser`: try one before saving it).
#[tauri::command]
async fn yt_my_playlists(state: State<'_, AppState>, browser: Option<youtube::Browser>) -> Res<Vec<youtube::PlaylistInfo>> {
    let browser = browser.or_else(|| youtube::account(&state.dirs.data)).ok_or("Pick the browser you're signed in to YouTube with first.")?;
    youtube::my_playlists(&state.dirs.tools, browser).await
}

#[tauri::command]
async fn yt_download(app: AppHandle, state: State<'_, AppState>, id: String) -> Res<String> {
    youtube::download(&app, &state.dirs.tools, &state.dirs.cache, &id)
        .await
        .map(|p| p.to_string_lossy().into_owned())
}

// ------------------------------------------------------------------ song --

fn stem_paths(dir: &Path, id: &str) -> Res<(PathBuf, PathBuf)> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Invalid source id".into());
    }
    Ok((dir.join(format!("{id}.instrumental.wav")), dir.join(format!("{id}.vocals.wav"))))
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SeparateProgress {
    /// The caller's job id; events for any other job are stale.
    job: u32,
    fraction: f64,
    /// Seconds of the song that are ready to play.
    ready: f64,
    /// Separation speed relative to real time.
    speed: f64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SeparateDone {
    job: u32,
    info: SongInfo,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SeparateError {
    job: u32,
    message: String,
}

/// Build the karaoke track from the original recording: the AI model splits
/// it into instrumental and vocals. Returns as soon as playback can begin;
/// the rest is separated in the background ("separate://progress", then
/// "separate://done" or "separate://error"). Results are cached per source.
#[tauri::command]
async fn song_separate(app: AppHandle, state: State<'_, AppState>, path: String, id: String, job: u32) -> Res<SongInfo> {
    state.engine.pause();
    let gen = state.generation.fetch_add(1, Relaxed) + 1;
    // Stop the separation feeding the previous recording; wait for it (at
    // most one model chunk) so the model is free and memory isn't doubled.
    Worker::stop(&state.worker).await;
    let sr = state.engine.sample_rate();
    let (inst_wav, vox_wav) = stem_paths(&state.dirs.stems, &id)?;
    let fresh = |s: &AppState| s.generation.load(Relaxed) == gen;

    if inst_wav.is_file() && vox_wav.is_file() {
        let (inst, vox, key) = blocking(move || -> Res<_> {
            let inst = audio::decode::decode_file(&inst_wav, sr)?;
            let vox = audio::decode::decode_file(&vox_wav, sr)?;
            let full: Vec<f32> = inst.iter().zip(&vox).map(|(a, b)| a + b).collect();
            let key = analysis::detect_key(&analysis::mono(&full), sr);
            Ok((inst, vox, key))
        })
        .await??;
        if !fresh(&state) {
            return Err("superseded".into());
        }
        *state.song.lock().unwrap() = Song {
            source: Some(path.into()),
            source_id: Some(id),
            job,
            inst: Some(Arc::new(inst)),
            guide: Some(Arc::new(vox)),
            key: Some(key),
            semitones: 0.0,
            tempo: 1.0,
            sr,
            ..Default::default()
        };
        state.engine.set_track(None, 0);
        return apply_track(&state).await;
    }

    if !audio::separate::AVAILABLE {
        return Err(audio::separate::UNAVAILABLE.into());
    }
    // This song needs the model now: background preparation gives way (it
    // is picked up again later from the main page).
    Worker::stop(&state.background).await;
    if !fresh(&state) {
        return Err("superseded".into());
    }
    let model = tools::ensure_model(&app, &state.dirs.tools).await?;
    let p = PathBuf::from(&path);
    let (mix, key) = blocking(move || -> Res<_> {
        let mix = audio::decode::decode_file(&p, MODEL_RATE)?;
        let key = analysis::detect_key(&analysis::mono(&mix), MODEL_RATE);
        Ok((mix, key))
    })
    .await??;
    if !fresh(&state) {
        return Err("superseded".into());
    }

    let frames = ((mix.len() / 2) as f64 * sr as f64 / MODEL_RATE as f64).round() as usize;
    let (inst_buf, inst_w) = Growing::new(frames * 2);
    let (vox_buf, vox_w) = Growing::new(frames * 2);
    let id_for_job = id.clone();
    let info_now = {
        let mut s = state.song.lock().unwrap();
        *s = Song {
            source: Some(path.into()),
            source_id: Some(id),
            job,
            key: Some(key),
            semitones: 0.0,
            tempo: 1.0,
            sr,
            separating: Some(frames as u64),
            ..Default::default()
        };
        info(&s)
    };
    let track = Track { audio: Buf::Growing(inst_buf.clone()), guide: Some(Buf::Growing(vox_buf.clone())), guide_offset: 0 };
    state.engine.set_track(Some(Arc::new(track)), 0);
    start_reference(&state);

    let ctl = Arc::new(JobCtl { id: id_for_job, cancel: AtomicBool::new(false), detached: AtomicBool::new(false), lookahead: AtomicBool::new(false) });
    let work = SeparationJob {
        app: app.clone(),
        job,
        separator: state.separator.clone(),
        model,
        mix,
        sr,
        gen,
        live: Some(Live { inst_w, vox_w, inst_buf, vox_buf }),
        inst_wav,
        vox_wav,
        ctl: ctl.clone(),
    };
    let handle = std::thread::Builder::new()
        .name("vocal-separation".into())
        .spawn(move || work.run())
        .map_err(|e| e.to_string())?;
    *state.worker.lock().unwrap() = Some(Worker { handle, ctl });
    Ok(info_now)
}

/// Separate a song straight into the stem cache, without loading it, so it
/// starts instantly later. Returns `false` if it was already cached and
/// `true` once the work has started ("stems://progress", then "stems://ready"
/// or "stems://error"). Fails with "busy" while another separation runs or
/// while singing.
///
/// `lookahead`: the next song of a team battle. It may run while singing,
/// on a few CPU threads, once the song being sung is separated; a paused
/// background job gives way to it.
#[tauri::command]
async fn stems_prepare(app: AppHandle, state: State<'_, AppState>, path: String, id: String, lookahead: Option<bool>) -> Res<bool> {
    let lookahead = lookahead.unwrap_or(false);
    let (inst_wav, vox_wav) = stem_paths(&state.dirs.stems, &id)?;
    if inst_wav.is_file() && vox_wav.is_file() {
        return Ok(false);
    }
    if !audio::separate::AVAILABLE {
        return Err(audio::separate::UNAVAILABLE.into());
    }
    if lookahead {
        if Worker::running(&state.worker) {
            return Err("busy".into());
        }
        let current = state
            .background
            .lock()
            .unwrap()
            .as_ref()
            .filter(|w| !w.handle.is_finished())
            .map(|w| (w.ctl.id.clone(), w.ctl.lookahead.load(Relaxed)));
        match current {
            Some((cur, _)) if cur == id => return Ok(true), // already on it
            Some((_, true)) => return Err("busy".into()),
            // A job paused while singing (another song) makes room.
            Some((_, false)) => Worker::stop(&state.background).await,
            None => {}
        }
    }
    let busy = |s: &AppState| (!lookahead && s.bg_paused.load(Relaxed)) || Worker::running(&s.worker) || Worker::running(&s.background);
    if busy(&state) {
        return Err("busy".into());
    }
    let model = tools::ensure_model(&app, &state.dirs.tools).await?;
    let p = PathBuf::from(&path);
    let mix = blocking(move || audio::decode::decode_file(&p, MODEL_RATE)).await??;
    // Decoding takes a moment; the user may have started singing meanwhile.
    if busy(&state) {
        return Err("busy".into());
    }
    let ctl = Arc::new(JobCtl { id, cancel: AtomicBool::new(false), detached: AtomicBool::new(true), lookahead: AtomicBool::new(lookahead) });
    let work = SeparationJob {
        app: app.clone(),
        job: 0,
        separator: state.separator.clone(),
        model,
        mix,
        sr: MODEL_RATE,
        gen: 0,
        live: None,
        inst_wav,
        vox_wav,
        ctl: ctl.clone(),
    };
    let handle = std::thread::Builder::new()
        .name("vocal-separation-bg".into())
        .spawn(move || work.run())
        .map_err(|e| e.to_string())?;
    *state.background.lock().unwrap() = Some(Worker { handle, ctl });
    Ok(true)
}

/// Pause (while singing) or resume background separation.
#[tauri::command]
fn background_pause(state: State<'_, AppState>, paused: bool) {
    state.bg_paused.store(paused, Relaxed);
}

/// The team battle is over: a song being prepared ahead becomes ordinary
/// background work (it pauses while singing and resumes on the main page).
#[tauri::command]
fn lookahead_end(state: State<'_, AppState>) {
    if let Some(w) = state.background.lock().unwrap().as_ref() {
        w.ctl.lookahead.store(false, Relaxed);
    }
}

/// Saved GPU checks (see `separate::GpuCheck`), in the app data folder.
const GPU_CHECKS: &str = "gpu-check.json";
/// The separation setting (auto / GPU / CPU), in the app data folder.
const SEPARATION_SETTINGS: &str = "separation.json";

#[derive(Serialize, Deserialize, Default)]
struct SeparationSettings {
    #[serde(default)]
    accel: Accel,
}

fn load_accel(data: &Path) -> Accel {
    std::fs::read(data.join(SEPARATION_SETTINGS))
        .ok()
        .and_then(|b| serde_json::from_slice::<SeparationSettings>(&b).ok())
        .map(|s| s.accel)
        .unwrap_or_default()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SeparationInfo {
    /// AI separation runs on this computer at all.
    available: bool,
    accel: Accel,
    /// "DirectML", "CoreML", or None when there is no GPU backend.
    gpu_backend: Option<&'static str>,
    /// The saved GPU check of the current model, if it ran.
    check: Option<GpuCheck>,
    /// Whether the loaded model runs on the GPU (None: not loaded right now).
    on_gpu: Option<bool>,
}

#[tauri::command]
fn separation_info(state: State<'_, AppState>) -> SeparationInfo {
    let backend = audio::separate::GPU_BACKEND;
    let check = audio::separate::load_checks(&state.dirs.data.join(GPU_CHECKS))
        .into_iter()
        .find(|c| c.model == MODEL.file && Some(c.backend.as_str()) == backend);
    let on_gpu = state.separator.try_lock().ok().and_then(|s| s.as_ref().map(|(_, _, sep)| sep.on_gpu()));
    SeparationInfo { available: audio::separate::AVAILABLE, accel: *state.accel.lock().unwrap(), gpu_backend: backend, check, on_gpu }
}

/// Change where separation runs; the model is reloaded for the next song.
#[tauri::command]
fn separation_set_accel(state: State<'_, AppState>, accel: Accel) -> Res<()> {
    *state.accel.lock().unwrap() = accel;
    let json = serde_json::to_vec_pretty(&SeparationSettings { accel }).map_err(|e| e.to_string())?;
    std::fs::write(state.dirs.data.join(SEPARATION_SETTINGS), json).map_err(|e| e.to_string())
}

/// Test the GPU again (e.g. after a driver update): same result, how fast.
#[tauri::command]
async fn separation_check(app: AppHandle, state: State<'_, AppState>) -> Res<GpuCheck> {
    if Worker::running(&state.worker) || Worker::running(&state.background) {
        return Err("A song is being separated right now. Try again once it is done.".into());
    }
    let model = tools::ensure_model(&app, &state.dirs.tools).await?;
    // The check loads the model twice: free the cached copy first.
    *state.separator.lock().unwrap() = None;
    let checks = state.dirs.data.join(GPU_CHECKS);
    blocking(move || audio::separate::gpu_check(&model, MODEL.config, &checks, true)).await?
}

/// Buffers a separation streams into while its song is playing.
struct Live {
    inst_w: GrowingWriter,
    vox_w: GrowingWriter,
    inst_buf: Arc<Growing>,
    vox_buf: Arc<Growing>,
}

struct SeparationJob {
    app: AppHandle,
    job: u32,
    separator: Arc<Mutex<Option<(Accel, bool, Separator)>>>,
    model: PathBuf,
    /// Interleaved stereo at [`MODEL_RATE`].
    mix: Vec<f32>,
    sr: u32,
    gen: u32,
    /// None for cache-only (background) jobs.
    live: Option<Live>,
    inst_wav: PathBuf,
    vox_wav: PathBuf,
    ctl: Arc<JobCtl>,
}

impl SeparationJob {
    fn run(self) {
        let app = self.app.clone();
        let (gen, job, ctl) = (self.gen, self.job, self.ctl.clone());
        let bufs = self.live.as_ref().map(|l| (l.inst_buf.clone(), l.vox_buf.clone()));
        let result = self.separate();
        let state = app.state::<AppState>();
        if result.is_ok() {
            let _ = app.emit("stems://ready", StemsEvent { id: ctl.id.clone(), message: None });
        }
        if ctl.detached.load(Relaxed) || state.generation.load(Relaxed) != gen {
            // Cache-only, or superseded by another song that owns the UI now.
            if let Err(e) = result {
                if ctl.detached.load(Relaxed) && e != "cancelled" && e != "superseded" {
                    let _ = app.emit("stems://error", StemsEvent { id: ctl.id.clone(), message: Some(e) });
                }
            }
            return;
        }
        let Some((inst_buf, vox_buf)) = bufs else { return };
        let result = result.and_then(|()| {
            // Swap the growing buffers for regular ones so key/tempo changes
            // work; same samples, so playback doesn't skip.
            {
                let mut s = state.song.lock().unwrap();
                s.inst = Some(Arc::new(inst_buf.ready_slice().to_vec()));
                s.guide = Some(Arc::new(vox_buf.ready_slice().to_vec()));
                s.separating = None;
            }
            tauri::async_runtime::block_on(apply_track(&state))
        });
        match result {
            Ok(info) => {
                let _ = app.emit("separate://done", SeparateDone { job, info });
            }
            Err(e) if e == "cancelled" || e == "superseded" => {}
            Err(message) => {
                let _ = app.emit("separate://error", SeparateError { job, message });
            }
        }
    }

    fn separate(self) -> Res<()> {
        let Self { app, job, separator, model, mix, sr, gen, mut live, inst_wav, vox_wav, ctl, .. } = self;
        let state = app.state::<AppState>();
        let accel = *state.accel.lock().unwrap();
        // A song prepared ahead while someone sings: few CPU threads.
        let light = ctl.lookahead.load(Relaxed);
        let cached = separator.lock().unwrap().take();
        let mut sep = match cached {
            // Loaded for another setting (changed in Audio setup), or for the
            // other thread budget: reload (a fraction of a second).
            Some((made, was_light, sep)) if made == accel && was_light == light => sep,
            stale => {
                // Free the old model's memory before loading the new one.
                drop(stale);
                let checks = state.dirs.data.join(GPU_CHECKS);
                Separator::load(&model, MODEL.config, accel, &checks, light.then_some(LOOKAHEAD_THREADS))?
            }
        };
        let result = Self::stream(&app, &state, &mut sep, &ctl, job, gen, &mix, sr, live.as_mut());
        // Keep the model loaded for the next song, whatever happened.
        *separator.lock().unwrap() = Some((accel, light, sep));
        let (inst_all, vox_all) = result?;
        if let Some(l) = live {
            l.inst_w.finish();
            l.vox_w.finish();
        }
        // Written under a temporary name and renamed, so a crash or a quit
        // mid-write never leaves a truncated file that looks cached.
        let write = |path: &Path, data: &[f32]| -> Res<()> {
            let tmp = path.with_extension("wav.part");
            audio::decode::write_wav(&tmp, data, MODEL_RATE)?;
            std::fs::rename(&tmp, path).map_err(|e| e.to_string())
        };
        // A failed cache write only costs time next play.
        if let Err(e) = write(&vox_wav, &vox_all).and_then(|_| write(&inst_wav, &inst_all)) {
            if ctl.detached.load(Relaxed) {
                return Err(format!("Couldn't save the separated song: {e}"));
            }
        }
        Ok(())
    }

    /// Whether to keep going after a model chunk. A job feeding playback
    /// stops when its song is replaced; a detached one only when cancelled,
    /// and waits here while background work is paused (singing).
    fn keep_going(state: &AppState, ctl: &JobCtl, gen: u32) -> bool {
        loop {
            if ctl.cancel.load(Relaxed) {
                return false;
            }
            if !ctl.detached.load(Relaxed) {
                return state.generation.load(Relaxed) == gen;
            }
            if !state.bg_paused.load(Relaxed) || ctl.lookahead.load(Relaxed) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Run the model over the song, streaming results into the playback
    /// buffers (if any). Returns the full-rate stems for the cache.
    #[allow(clippy::too_many_arguments)]
    fn stream(
        app: &AppHandle,
        state: &AppState,
        sep: &mut Separator,
        ctl: &JobCtl,
        job: u32,
        gen: u32,
        mix: &[f32],
        sr: u32,
        mut live: Option<&mut Live>,
    ) -> Res<(Vec<f32>, Vec<f32>)> {
        let mut rs_inst = audio::decode::StreamResampler::new(MODEL_RATE, sr)?;
        let mut rs_vox = audio::decode::StreamResampler::new(MODEL_RATE, sr)?;
        let mut inst_all = Vec::with_capacity(mix.len());
        let mut vox_all = Vec::with_capacity(mix.len());
        let (mut out, mut vox) = (Vec::new(), Vec::new());
        let started = Instant::now();
        let mut failure: Option<String> = None;
        sep.run(mix, |seg, fraction| {
            if !Self::keep_going(state, ctl, gen) {
                return false;
            }
            let base = inst_all.len();
            vox.clear();
            vox.extend(seg.iter().enumerate().map(|(i, &v)| mix[base + i] - v));
            inst_all.extend_from_slice(seg);
            vox_all.extend_from_slice(&vox);
            if ctl.detached.load(Relaxed) {
                let _ = app.emit("stems://progress", StemsProgress { id: ctl.id.clone(), fraction: fraction as f64 });
                // Nobody listens to the playback buffers any more.
                live = None;
                return true;
            }
            if let Some(l) = live.as_deref_mut() {
                for (rs, src, w) in [(&mut rs_inst, seg, &mut l.inst_w), (&mut rs_vox, &vox[..], &mut l.vox_w)] {
                    if let Err(e) = rs.push(src, &mut out) {
                        failure = Some(e);
                        return false;
                    }
                    w.append(&out);
                }
            }
            let ready = inst_all.len() as f64 / 2.0 / MODEL_RATE as f64;
            let speed = ready / started.elapsed().as_secs_f64().max(1e-3);
            let _ = app.emit("separate://progress", SeparateProgress { job, fraction: fraction as f64, ready, speed });
            true
        })
        .map_err(|e| failure.clone().unwrap_or(e))?;
        if let Some(l) = live {
            rs_inst.flush(&mut out)?;
            l.inst_w.append(&out);
            rs_vox.flush(&mut out)?;
            l.vox_w.append(&out);
        }
        Ok((inst_all, vox_all))
    }
}

/// Which of these sources already have separated stems on disk (their
/// songs start instantly).
#[tauri::command]
fn stems_cached(state: State<'_, AppState>, ids: Vec<String>) -> Vec<String> {
    ids.into_iter()
        .filter(|id| stem_paths(&state.dirs.stems, id).map(|(i, v)| i.is_file() && v.is_file()).unwrap_or(false))
        .collect()
}

/// Fallback when the AI model can't run: a basic centre-channel remover.
#[tauri::command]
async fn song_vocal_removal(state: State<'_, AppState>, path: String) -> Res<SongInfo> {
    state.engine.pause();
    let gen = state.generation.fetch_add(1, Relaxed) + 1;
    let sr = state.engine.sample_rate();
    let p = PathBuf::from(&path);
    let (inst, guide, key) = blocking(move || -> Res<_> {
        let guide = audio::decode::decode_file(&p, sr)?;
        let inst = analysis::remove_center(&guide, sr);
        let key = analysis::detect_key(&analysis::mono(&guide), sr);
        Ok((inst, guide, key))
    })
    .await??;
    if state.generation.load(Relaxed) != gen {
        return Err("superseded".into());
    }
    *state.song.lock().unwrap() = Song {
        source: Some(path.into()),
        inst: Some(Arc::new(inst)),
        guide: Some(Arc::new(guide)),
        key: Some(key),
        semitones: 0.0,
        tempo: 1.0,
        sr,
        vocal_removed: true,
        ..Default::default()
    };
    state.engine.set_track(None, 0);
    apply_track(&state).await
}

#[tauri::command]
async fn song_transform(state: State<'_, AppState>, semitones: f32, tempo: f32) -> Res<SongInfo> {
    {
        let mut s = state.song.lock().unwrap();
        if s.separating.is_some() {
            return Err("Key and tempo changes unlock once the vocals are separated.".into());
        }
        s.semitones = semitones.clamp(-12.0, 12.0);
        s.tempo = tempo.clamp(0.5, 1.5);
    }
    apply_track(&state).await
}

#[tauri::command]
fn song_unload(state: State<'_, AppState>) {
    // A separation still running for this song finishes in the background
    // so the song starts instantly next time. Detach before bumping the
    // generation, or the job would see the bump and stop.
    let fg = state.worker.lock().unwrap().take();
    if let Some(w) = fg.filter(|w| !w.handle.is_finished()) {
        w.ctl.detached.store(true, Relaxed);
        if let Some(old) = state.background.lock().unwrap().replace(w) {
            // Exits at its next model chunk and is picked up again later.
            old.ctl.cancel.store(true, Relaxed);
        }
    }
    state.generation.fetch_add(1, Relaxed);
    state.engine.pause();
    state.engine.set_track(None, 0);
    *state.song.lock().unwrap() = Song::default();
    state.ref_gen.fetch_add(1, Relaxed);
    *state.reference.lock().unwrap() = RefUpdate::default();
    let _ = state.app.emit("reference://notes", RefUpdate::default());
}

// ------------------------------------------------------------- transport --

#[tauri::command]
fn transport_play(state: State<'_, AppState>) {
    state.engine.play();
}

#[tauri::command]
fn transport_pause(state: State<'_, AppState>) {
    state.engine.pause();
}

#[tauri::command]
fn transport_seek(state: State<'_, AppState>, seconds: f64) {
    let sr = state.engine.sample_rate() as f64;
    state.engine.seek_frames((seconds.max(0.0) * sr) as u64);
}

#[tauri::command]
fn set_params(state: State<'_, AppState>, params: Vec<(String, f32)>) -> Vec<String> {
    params
        .into_iter()
        .filter(|(k, v)| !state.engine.shared.params.set(k, *v))
        .map(|(k, _)| k)
        .collect()
}

// ----------------------------------------------------------------- audio --

#[tauri::command]
fn audio_devices() -> DeviceList {
    engine::list_devices()
}

#[tauri::command]
async fn audio_open(
    app: AppHandle,
    state: State<'_, AppState>,
    input: Option<String>,
    output: Option<String>,
    buffer: Option<u32>,
    // Blue and red team mics (null = automatic).
    players: Option<[Option<MicRef>; 2]>,
) -> Res<AudioStatus> {
    let engine = state.engine.clone();
    let players = players.unwrap_or_default();
    let status = blocking(move || engine.open(DeviceChoice { input, output, buffer, players })).await??;
    // A new device may run at a different rate; rebuild the song if so.
    let reload = {
        let s = state.song.lock().unwrap();
        let loaded = s.inst.is_some() || s.separating.is_some();
        (loaded && s.sr != status.sample_rate).then(|| (s.source.clone(), s.source_id.clone(), s.vocal_removed, s.job))
    };
    if let Some((Some(source), id, removed, job)) = reload {
        let source = source.to_string_lossy().into_owned();
        match (removed, id) {
            (false, Some(id)) => {
                // Same job id, so the UI keeps following its progress.
                song_separate(app, state.clone(), source, id, job).await?;
            }
            _ => {
                song_vocal_removal(state.clone(), source).await?;
            }
        }
    }
    Ok(status)
}

#[tauri::command]
fn audio_status(state: State<'_, AppState>) -> AudioStatus {
    state.engine.status()
}

#[tauri::command]
fn record_start(state: State<'_, AppState>, name: String) -> Res<String> {
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || " -_()".contains(c) { c } else { '_' })
        .collect::<String>()
        .trim()
        .chars()
        .take(100)
        .collect();
    let mut path = state.dirs.recordings.join(format!("{safe}.wav"));
    let mut n = 2;
    while path.exists() {
        path = state.dirs.recordings.join(format!("{safe} ({n}).wav"));
        n += 1;
    }
    state.engine.start_recording(path.clone())?;
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
fn record_stop(state: State<'_, AppState>) -> Res<Option<String>> {
    Ok(state.engine.stop_recording()?.map(|p| p.to_string_lossy().into_owned()))
}

// ------------------------------------------------------------- voice lab --

#[tauri::command]
fn lab_record(state: State<'_, AppState>) -> Res<()> {
    state.engine.lab_record()
}

#[tauri::command]
fn lab_stop_record(state: State<'_, AppState>) -> Res<f64> {
    state.engine.lab_stop_record()
}

#[tauri::command]
fn lab_play(state: State<'_, AppState>, looped: bool) -> Res<()> {
    state.engine.lab_play(looped)
}

#[tauri::command]
fn lab_stop(state: State<'_, AppState>) {
    state.engine.lab_stop();
}

#[tauri::command]
fn lab_bypass(state: State<'_, AppState>, on: bool) {
    state.engine.shared.lab_bypass.store(on, Relaxed);
}

/// Render the take through the current settings and save it as a WAV.
#[tauri::command]
async fn lab_export(state: State<'_, AppState>) -> Res<String> {
    let take = state.engine.lab_take().ok_or("Record a take first")?;
    let sr = state.engine.sample_rate();
    let shared = state.engine.shared.clone();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = state.dirs.recordings.join(format!("Voice Lab take {stamp}.wav"));
    let out = path.clone();
    blocking(move || -> Res<()> {
        let mut chain = audio::chain::VocalChain::new(sr as f32);
        // Flush the chain's latency with a little silence at the end.
        let mut input = (*take).clone();
        input.extend(std::iter::repeat(0.0).take(sr as usize / 2));
        let mut stereo = Vec::new();
        chain.process(&input, &mut stereo, &shared.params, |_| {});
        let skip = chain.latency() * 2;
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let spec = hound::WavSpec { channels: 2, sample_rate: sr, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&out, spec).map_err(|e| e.to_string())?;
        for &x in stereo.iter().skip(skip) {
            w.write_sample((x.clamp(-1.0, 1.0) * 8_388_607.0) as i32).map_err(|e| e.to_string())?;
        }
        w.finalize().map_err(|e| e.to_string())
    })
    .await??;
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
fn recordings_dir(state: State<'_, AppState>) -> Res<String> {
    std::fs::create_dir_all(&state.dirs.recordings).map_err(|e| e.to_string())?;
    Ok(state.dirs.recordings.to_string_lossy().into_owned())
}

// ------------------------------------------------------------------ tick --

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Tick {
    pos: f64,
    duration: f64,
    playing: bool,
    ended: bool,
    recording: bool,
    mic: f32,
    /// Microphone channel being sung into (0 = left / SingStar blue).
    mic_channel: u32,
    out: f32,
    /// [song seconds, sung MIDI, corrected MIDI, target note, voiced 0/1, singer (mic channel)]
    pitch: Vec<(f64, f32, f32, i32, u8, u8)>,
    score: Score,
    /// Voice Lab: [state, position s, length s]
    lab: (u32, f64, f64),
    /// Waiting for the vocal separator to catch up.
    buffering: bool,
    /// Seconds of the song ready to play.
    ready: f64,
    error: Option<String>,
}

#[derive(Serialize, Clone, Copy, Default)]
#[serde(rename_all = "camelCase")]
struct Score {
    /// 0..100, average in-tune-ness of everything sung.
    accuracy: f32,
    /// Seconds of voiced singing counted.
    sung: f32,
    points: u32,
    streak: u32,
}

fn spawn_ticker(app: AppHandle, engine: Arc<Engine>, generation: Arc<AtomicU32>) {
    std::thread::Builder::new()
        .name("ui-ticker".into())
        .spawn(move || {
            let mut score = Score::default();
            let mut acc_sum = 0.0f64;
            let mut seen_gen = generation.load(Relaxed);
            let mut last_pos = 0u64;
            let mut held = 0u32;
            loop {
                std::thread::sleep(Duration::from_millis(33));
                let sh = &engine.shared;
                let sr = sh.sample_rate.load(Relaxed).max(1) as f64;
                let playing = sh.flags.playing.load(Relaxed);
                let pos = sh.position.load(Relaxed);
                // New song or rewound to the start: fresh score.
                let gen = generation.load(Relaxed);
                if gen != seen_gen || (pos < last_pos && pos < sr as u64) {
                    seen_gen = gen;
                    score = Score::default();
                    acc_sum = 0.0;
                }
                last_pos = pos;

                let mut pitch = Vec::new();
                // One ring per open mic device (two team mics may be on two devices).
                for cons in engine.frames.lock().unwrap().iter_mut() {
                    while let Some(f) = cons.try_pop() {
                        let fr = f.frame;
                        // The classic score follows the main singer; duets are scored per mic in the UI.
                        if fr.voiced && playing && f.ch == 0 {
                            let dev = (fr.input - fr.target as f32).abs();
                            let acc = (1.0 - dev / 0.5).clamp(0.0, 1.0);
                            acc_sum += acc as f64;
                            score.sung += 0.004;
                            if acc > 0.6 {
                                held += 1;
                                score.points += 1 + (score.streak / 100).min(4);
                                if held % 25 == 0 {
                                    score.streak += 1;
                                }
                            } else {
                                held = 0;
                                score.streak = 0;
                            }
                        }
                        pitch.push((f.pos as f64 / sr, fr.input, fr.output, fr.target, fr.voiced as u8, f.ch));
                    }
                }
                // Devices were drained one after the other: back in time order
                // (stable, so each singer's frames keep their order).
                pitch.sort_by(|a, b| a.0.total_cmp(&b.0));
                let voiced_frames = (score.sung / 0.004).max(1.0) as f64;
                score.accuracy = (acc_sum / voiced_frames * 100.0) as f32;

                let tick = Tick {
                    pos: pos as f64 / sr,
                    duration: sh.length.load(Relaxed) as f64 / sr,
                    playing,
                    ended: sh.ended.load(Relaxed),
                    recording: sh.flags.recording.load(Relaxed),
                    mic: sh.mic_peak.get(),
                    mic_channel: sh.mic_channel.load(Relaxed),
                    out: sh.out_peak.get(),
                    pitch,
                    score,
                    buffering: sh.buffering.load(Relaxed),
                    ready: engine.current_track().map(|t| t.ready_frames()).unwrap_or(0) as f64 / sr,
                    lab: (
                        sh.lab_state.load(Relaxed),
                        sh.lab_pos.load(Relaxed) as f64 / sr,
                        sh.lab_len.load(Relaxed) as f64 / sr,
                    ),
                    error: sh.stream_error.lock().unwrap().take(),
                };
                if app.emit("engine://tick", tick).is_err() {
                    break;
                }
            }
        })
        .expect("spawn ticker");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let paths = app.path();
            let data = paths.app_data_dir()?;
            let cache = paths.app_cache_dir()?.join("audio");
            let stems = paths.app_cache_dir()?.join("stems");
            let recordings = paths
                .audio_dir()
                .map(|d| d.join("Open Karaoke"))
                .unwrap_or_else(|_| data.join("recordings"));
            let dirs = Dirs { data: data.clone(), tools: data.join("bin"), cache: cache.clone(), stems: stems.clone(), recordings };
            std::fs::create_dir_all(&dirs.tools)?;
            std::fs::create_dir_all(&dirs.cache)?;
            std::fs::create_dir_all(&dirs.stems)?;
            secrets::init(&data);

            let engine = Engine::new();
            let generation = Arc::new(AtomicU32::new(0));
            spawn_ticker(app.handle().clone(), engine.clone(), generation.clone());

            let tools_dir = dirs.tools.clone();
            tauri::async_runtime::spawn(async move {
                youtube::prune_cache(&cache, 3 * 1024 * 1024 * 1024);
                youtube::prune_cache(&stems, 4 * 1024 * 1024 * 1024);
                tools::maybe_update_ytdlp(&tools_dir).await;
            });

            spawn_gpu_check(&dirs, load_accel(&data));
            app.manage(AppState {
                engine,
                dirs,
                song: Mutex::new(Song::default()),
                generation,
                separator: Arc::new(Mutex::new(None)),
                accel: Mutex::new(load_accel(&data)),
                worker: Mutex::new(None),
                background: Mutex::new(None),
                bg_paused: AtomicBool::new(false),
                app: app.handle().clone(),
                ref_gen: AtomicU32::new(0),
                reference: Mutex::new(RefUpdate::default()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            tools_status,
            tools_install,
            search_songs,
            get_lyrics,
            usdb_account,
            usdb_sign_in,
            usdb_sign_out,
            secrets_info,
            usdb_find,
            yt_search,
            yt_playlist_search,
            yt_playlist,
            yt_account,
            yt_set_account,
            yt_my_playlists,
            deezer_account,
            deezer_sign_in,
            deezer_sign_out,
            deezer_playlist_search,
            deezer_playlist,
            deezer_my_playlists,
            yt_download,
            song_separate,
            stems_cached,
            stems_prepare,
            background_pause,
            lookahead_end,
            separation_info,
            separation_set_accel,
            separation_check,
            reference_notes,
            song_vocal_removal,
            song_transform,
            song_unload,
            transport_play,
            transport_pause,
            transport_seek,
            set_params,
            audio_devices,
            audio_open,
            audio_status,
            record_start,
            record_stop,
            lab_record,
            lab_stop_record,
            lab_play,
            lab_stop,
            lab_bypass,
            lab_export,
            recordings_dir,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Open Karaoke");
}
