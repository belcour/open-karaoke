import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface ToolStatus {
  ready: boolean;
  ytdlp: boolean;
  deno: boolean;
  model: boolean;
}

export interface SongMeta {
  id: string;
  title: string;
  artist: string;
  album: string;
  duration: number;
  artwork: string | null;
  year: string | null;
  explicit: boolean;
}

export interface Lyrics {
  synced: string | null;
  plain: string | null;
  instrumental: boolean;
}

export interface Video {
  id: string;
  title: string;
  channel: string;
  duration: number | null;
  views: number | null;
}

export interface YtPlaylistInfo {
  id: string;
  title: string;
  owner: string;
  /** Number of videos; not given in search results. */
  count: number | null;
  thumbnail: string | null;
}

export interface YtPlaylist {
  info: YtPlaylistInfo;
  videos: Video[];
}

/** The browser whose YouTube sign-in opens the user's private playlists. */
export type YtBrowser = "firefox" | "chrome" | "edge" | "brave" | "safari";

export interface KeyEstimate {
  tonic: number;
  minor: boolean;
  confidence: number;
}

export interface SongInfo {
  duration: number;
  sourceDuration: number;
  key: KeyEstimate | null;
  semitones: number;
  tempo: number;
  hasGuide: boolean;
  /** The AI is still separating; playback can already start. */
  separating: boolean;
  vocalRemoved: boolean;
}

export interface SeparateProgress {
  /** The job this event belongs to; anything else is stale. */
  job: number;
  fraction: number;
  /** Seconds of the song ready to play. */
  ready: number;
  /** Separation speed relative to real time. */
  speed: number;
}

export interface DeviceList {
  inputs: string[];
  /** Channels each input delivers, in the order of `inputs` (SingStar: 2). */
  inputChannels: number[];
  outputs: string[];
  defaultInput: string | null;
  defaultOutput: string | null;
}

/** A team's microphone: an input device and one of its channels (-1 = all, mixed). */
export interface MicRef {
  device: string;
  channel: number;
}

/** The microphone a team ended up with. */
export interface PlayerMic {
  device: string | null;
  channel: number;
  /** Chosen automatically (no team mic set). */
  auto: boolean;
  error: string | null;
}

export interface AudioStatus {
  sampleRate: number;
  output: string;
  input: string | null;
  inputError: string | null;
  /** Channels the microphone delivers (2 for the SingStar adapter). */
  inputChannels: number;
  /** Team mics for team battles: blue, red. */
  players: PlayerMic[];
  buffer: number | null;
  latencyMs: number;
}

/** Where a password was saved: the system keychain, or a file in the app's data folder (no keychain here). */
export type Stored = "keychain" | "file";

export interface SignedIn {
  user: string;
  stored: Stored;
}

/** Where passwords are kept on this computer. They never come back to the UI. */
export interface SecretsInfo {
  keychain: boolean;
  /** "Windows Credential Manager", "the macOS Keychain" or "your system keyring". */
  name: string;
}

/** Where AI separation runs. */
export type Accel = "auto" | "gpu" | "cpu";

/** The one-time GPU test of the separation model on this computer. */
export interface GpuCheck {
  model: string;
  backend: string;
  /** The GPU ran the model and matched the CPU's result. */
  ok: boolean;
  /** Milliseconds per model chunk (about 6 s of audio). */
  gpuMs: number | null;
  cpuMs: number | null;
  error: string | null;
}

export interface SeparationInfo {
  available: boolean;
  accel: Accel;
  /** "DirectML", "CoreML", or null without GPU support. */
  gpuBackend: string | null;
  check: GpuCheck | null;
  /** Whether the loaded model runs on the GPU (null: not loaded right now). */
  onGpu: boolean | null;
}

/** An UltraStar song file from USDB. */
export interface UsdbSong {
  id: number;
  artist: string;
  title: string;
  txt: string;
}

/** A note of the original melody, in track seconds. */
export interface RefNote {
  start: number;
  end: number;
  midi: number;
}

export interface RefUpdate {
  notes: RefNote[];
  complete: boolean;
}

export interface Score {
  accuracy: number;
  sung: number;
  points: number;
  streak: number;
}

/** [song seconds, sung MIDI, corrected MIDI, target note, voiced 0/1, singer (0 main/blue, 1 red)] */
export type PitchPoint = [number, number, number, number, number, number];

export interface Tick {
  pos: number;
  duration: number;
  playing: boolean;
  ended: boolean;
  recording: boolean;
  mic: number;
  /** Mic channel being sung into (0 = left / SingStar blue). */
  micChannel: number;
  out: number;
  pitch: PitchPoint[];
  score: Score;
  /** Voice Lab: [state 0 idle / 1 recording / 2 playing, position s, length s] */
  lab: [number, number, number];
  /** Playback caught up with the separator and is waiting. */
  buffering: boolean;
  /** Seconds of the song ready to play. */
  ready: number;
  error: string | null;
}

export const api = {
  toolsStatus: () => invoke<ToolStatus>("tools_status"),
  toolsInstall: () => invoke<ToolStatus>("tools_install"),
  /** iTunes, else Deezer; or only `catalogue`. */
  searchSongs: (query: string, catalogue: "itunes" | "deezer" | null = null) => invoke<SongMeta[]>("search_songs", { query, catalogue }),
  getLyrics: (m: SongMeta) =>
    invoke<Lyrics>("get_lyrics", { artist: m.artist, title: m.title, album: m.album, duration: m.duration }),
  usdbAccount: () => invoke<string | null>("usdb_account"),
  usdbSignIn: (user: string, pass: string) => invoke<SignedIn>("usdb_sign_in", { user, pass }),
  secretsInfo: () => invoke<SecretsInfo>("secrets_info"),
  usdbSignOut: () => invoke<void>("usdb_sign_out"),
  usdbFind: (m: SongMeta, refresh = false) => invoke<UsdbSong | null>("usdb_find", { artist: m.artist, title: m.title, refresh }),
  ytSearch: (query: string, limit = 10) => invoke<Video[]>("yt_search", { query, limit }),
  ytDownload: (id: string) => invoke<string>("yt_download", { id }),
  ytPlaylistSearch: (query: string, limit = 12) => invoke<YtPlaylistInfo[]>("yt_playlist_search", { query, limit }),
  ytPlaylist: (id: string) => invoke<YtPlaylist>("yt_playlist", { id }),
  deezerAccount: () => invoke<string | null>("deezer_account"),
  /** Sign in with the `arl` cookie of a deezer.com session. */
  deezerSignIn: (arl: string) => invoke<SignedIn>("deezer_sign_in", { arl }),
  deezerSignOut: () => invoke<void>("deezer_sign_out"),
  deezerPlaylistSearch: (query: string, limit = 12) => invoke<YtPlaylistInfo[]>("deezer_playlist_search", { query, limit }),
  /** A playlist (id or shared link), its tracks as songs. */
  deezerPlaylist: (id: string) => invoke<{ info: YtPlaylistInfo; tracks: SongMeta[] }>("deezer_playlist", { id }),
  deezerMyPlaylists: () => invoke<YtPlaylistInfo[]>("deezer_my_playlists"),
  ytAccount: () => invoke<YtBrowser | null>("yt_account"),
  ytSetAccount: (browser: YtBrowser | null) => invoke<void>("yt_set_account", { browser }),
  /** The signed-in user's playlists; `browser` tries one before it is saved. */
  ytMyPlaylists: (browser: YtBrowser | null = null) => invoke<YtPlaylistInfo[]>("yt_my_playlists", { browser }),
  songSeparate: (path: string, id: string, job: number) => invoke<SongInfo>("song_separate", { path, id, job }),
  stemsCached: (ids: string[]) => invoke<string[]>("stems_cached", { ids }),
  /** Separate into the cache only. false = already cached; rejects with "busy". */
  /** `lookahead`: the next song of a team battle, prepared while the current one is sung. */
  stemsPrepare: (path: string, id: string, lookahead = false) => invoke<boolean>("stems_prepare", { path, id, lookahead }),
  lookaheadEnd: () => invoke<void>("lookahead_end"),
  backgroundPause: (paused: boolean) => invoke<void>("background_pause", { paused }),
  referenceNotes: () => invoke<RefUpdate>("reference_notes"),
  songVocalRemoval: (path: string) => invoke<SongInfo>("song_vocal_removal", { path }),
  songTransform: (semitones: number, tempo: number) => invoke<SongInfo>("song_transform", { semitones, tempo }),
  songUnload: () => invoke<void>("song_unload"),
  play: () => invoke<void>("transport_play"),
  pause: () => invoke<void>("transport_pause"),
  seek: (seconds: number) => invoke<void>("transport_seek", { seconds }),
  setParams: (params: [string, number][]) => invoke<string[]>("set_params", { params }),
  audioDevices: () => invoke<DeviceList>("audio_devices"),
  audioOpen: (input: string | null, output: string | null, buffer: number | null, players: [MicRef | null, MicRef | null]) =>
    invoke<AudioStatus>("audio_open", { input, output, buffer, players }),
  audioStatus: () => invoke<AudioStatus>("audio_status"),
  separationInfo: () => invoke<SeparationInfo>("separation_info"),
  separationSetAccel: (accel: Accel) => invoke<void>("separation_set_accel", { accel }),
  separationCheck: () => invoke<GpuCheck>("separation_check"),
  recordStart: (name: string) => invoke<string>("record_start", { name }),
  recordStop: () => invoke<string | null>("record_stop"),
  labRecord: () => invoke<void>("lab_record"),
  labStopRecord: () => invoke<number>("lab_stop_record"),
  labPlay: (looped: boolean) => invoke<void>("lab_play", { looped }),
  labStop: () => invoke<void>("lab_stop"),
  labBypass: (on: boolean) => invoke<void>("lab_bypass", { on }),
  labExport: () => invoke<string>("lab_export"),
  recordingsDir: () => invoke<string>("recordings_dir"),
};

export function onTick(cb: (t: Tick) => void): Promise<UnlistenFn> {
  return listen<Tick>("engine://tick", (e) => cb(e.payload));
}

export function onSetupProgress(cb: (p: { step: string; label: string; fraction: number }) => void) {
  return listen<{ step: string; label: string; fraction: number }>("setup://progress", (e) => cb(e.payload));
}

export function onSeparateProgress(cb: (p: SeparateProgress) => void) {
  return listen<SeparateProgress>("separate://progress", (e) => cb(e.payload));
}

export function onSeparateDone(cb: (e: { job: number; info: SongInfo }) => void) {
  return listen<{ job: number; info: SongInfo }>("separate://done", (e) => cb(e.payload));
}

export function onSeparateError(cb: (e: { job: number; message: string }) => void) {
  return listen<{ job: number; message: string }>("separate://error", (e) => cb(e.payload));
}

/** The original melody of the loaded track, as it gets analysed. */
export function onReferenceNotes(cb: (r: RefUpdate) => void) {
  return listen<RefUpdate>("reference://notes", (e) => cb(e.payload));
}

/** Background (cache-only) separation, keyed by source id. */
export function onStemsProgress(cb: (p: { id: string; fraction: number }) => void) {
  return listen<{ id: string; fraction: number }>("stems://progress", (e) => cb(e.payload));
}

export function onStemsReady(cb: (e: { id: string }) => void) {
  return listen<{ id: string }>("stems://ready", (e) => cb(e.payload));
}

export function onStemsError(cb: (e: { id: string; message: string | null }) => void) {
  return listen<{ id: string; message: string | null }>("stems://error", (e) => cb(e.payload));
}

export function onDownloadProgress(cb: (p: { id: string; fraction: number }) => void) {
  return listen<{ id: string; fraction: number }>("download://progress", (e) => cb(e.payload));
}

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}
