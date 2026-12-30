/**
 * Playlists as song lists for the team karaoke.
 *
 * Every source (YouTube now; Deezer, Spotify and files on disk later) only
 * has to search and open playlists, describing each entry as a
 * [`PlaylistTrack`]. The rest is shared: each track is matched to the song
 * catalogue (iTunes / Deezer search, as when searching by hand) and checked
 * for lyrics, a few at a time in the background, and the songs that pass
 * join the battle's play order as they come. The heavy work (download, AI
 * separation) happens later, one song ahead of the singing.
 */
import { api, type SongMeta, type Video } from "./api";

export type SourceId = "youtube" | "deezer" | "spotify" | "local";

export interface PlaylistInfo {
  source: SourceId;
  id: string;
  title: string;
  owner: string;
  /** Number of tracks, when the source says (YouTube search results don't). */
  count: number | null;
  thumbnail: string | null;
}

/** One entry of a playlist, as its source describes it. */
export interface PlaylistTrack {
  /** Unique within the source (YouTube: the video id). */
  key: string;
  /** What the source calls it: a video title may hold the artist too. */
  title: string;
  /** When the source keeps it apart from the title (Deezer, Spotify). */
  artist: string | null;
  duration: number | null;
  /** A recording that comes with the playlist (YouTube: the video itself). */
  recording: Video | null;
  /** The song itself, when the source is a music catalogue (Deezer): no search needed. */
  known?: SongMeta | null;
}

export interface PlaylistSource {
  id: SourceId;
  name: string;
  /** false: shown as coming soon. */
  ready: boolean;
  /** What the search box asks for. */
  placeholder: string;
  /** The playlist id in a pasted link (or a bare id), else null. */
  parseLink(text: string): string | null;
  search(query: string): Promise<PlaylistInfo[]>;
  /** The user's own playlists, private ones too (needs their account). */
  mine?(): Promise<PlaylistInfo[]>;
  /** Whether the account `mine` needs is set up. */
  signedIn?(): Promise<boolean>;
  open(id: string): Promise<{ info: PlaylistInfo; tracks: PlaylistTrack[] }>;
}

// ------------------------------------------------------------------ sources

/** YouTube and YouTube Music playlist links, or a bare playlist id. */
export function youtubePlaylistId(text: string): string | null {
  const t = text.trim();
  // Liked videos (LL) and Watch later (WL) open with the user's account.
  const fromUrl = t.match(/[?&]list=([\w-]{10,64}|LL|WL)(?![\w-])/)?.[1];
  // Browse ids ("VLPL…") are the playlist id with a prefix.
  const bare = /^(VL)?((?:PL|OL|RD|UU|FL)[\w-]{10,62})$/.exec(t)?.[2];
  return fromUrl ?? bare ?? null;
}

const youtube: PlaylistSource = {
  id: "youtube",
  name: "YouTube",
  ready: true,
  placeholder: "Search YouTube playlists, or paste a playlist link",
  parseLink: youtubePlaylistId,
  search: async (query) => (await api.ytPlaylistSearch(query)).map((p) => ({ source: "youtube" as const, ...p })),
  mine: async () => (await api.ytMyPlaylists()).map((p) => ({ source: "youtube" as const, ...p })),
  signedIn: async () => !!(await api.ytAccount()),
  open: async (id) => {
    const p = await api.ytPlaylist(id);
    return {
      info: { source: "youtube", ...p.info },
      tracks: p.videos.map((v) => ({ key: v.id, title: v.title, artist: null, duration: v.duration, recording: v })),
    };
  },
};

/**
 * Deezer playlist links ("deezer.com/fr/playlist/908622995"), shared links
 * (link.deezer.com/s/…, opened by the backend), or a bare playlist id.
 */
export function deezerPlaylistId(text: string): string | null {
  const t = text.trim();
  const fromUrl = /^https?:\/\/(?:www\.)?deezer\.com\/(?:[a-z]{2}(?:-[a-z]{2})?\/)?playlist\/(\d{1,20})(?!\d)/i.exec(t)?.[1];
  if (fromUrl) return fromUrl;
  if (/^https:\/\/(link\.deezer\.com|deezer\.page\.link)\/\S+$/i.test(t)) return t;
  // A bare number long enough not to be a search ("1999").
  return /^\d{6,20}$/.test(t) ? t : null;
}

const deezer: PlaylistSource = {
  id: "deezer",
  name: "Deezer",
  ready: true,
  placeholder: "Search Deezer playlists, or paste a playlist link",
  parseLink: deezerPlaylistId,
  search: async (query) => (await api.deezerPlaylistSearch(query)).map((p) => ({ source: "deezer" as const, ...p })),
  mine: async () => (await api.deezerMyPlaylists()).map((p) => ({ source: "deezer" as const, ...p })),
  signedIn: async () => !!(await api.deezerAccount()),
  open: async (id) => {
    const p = await api.deezerPlaylist(id);
    return {
      info: { source: "deezer", ...p.info },
      tracks: p.tracks.map((m) => ({ key: m.id, title: m.title, artist: m.artist, duration: m.duration || null, recording: null, known: m })),
    };
  },
};

const soon = (id: SourceId, name: string): PlaylistSource => ({
  id,
  name,
  ready: false,
  placeholder: `${name} playlists are coming soon`,
  parseLink: () => null,
  search: () => Promise.reject(new Error(`${name} isn't supported yet.`)),
  open: () => Promise.reject(new Error(`${name} isn't supported yet.`)),
});

export const SOURCES: PlaylistSource[] = [youtube, deezer, soon("spotify", "Spotify"), soon("local", "Local Files")];

export const sourceById = (id: SourceId) => SOURCES.find((s) => s.id === id)!;

// ----------------------------------------------------------------- matching

const norm = (s: string) =>
  s
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/&/g, " and ")
    .replace(/[^a-z0-9 ]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();

/** A karaoke channel's upload: its name in the title isn't the artist's. */
const KARAOKE_UPLOAD = /karaoke|instrumental|sing ?along|backing track/i;

/** Words that describe the upload, not the song. */
const NOISE =
  /\b(karaoke( version| video)?|instrumental( version)?|sing ?along|with lyrics|lyrics? video|lyrics|official( music)? (video|audio)|official|music video|visuali[sz]er|hd|hq|4k|remaster(ed)?( \d{4})?|in the style of|backing track|karafun|sing king|stingray)\b/gi;

/**
 * The words naming the song in a video title: "Total Eclipse of the Heart -
 * Bonnie Tyler | Karaoke Version | KaraFun" → "Total Eclipse of the Heart
 * Bonnie Tyler". Brackets, "| …" tags and upload words go; so does a
 * karaoke channel's name ("… - You Sing The Hits"), but not an artist's own
 * channel ("Gorillaz - Clint Eastwood (Official Video)" on Gorillaz).
 */
export function songWords(title: string, channel = ""): string {
  // "YouSingTheHits" is "You Sing The Hits" in titles.
  const solid = (s: string) => norm(s).replace(/ /g, "");
  const karaoke = KARAOKE_UPLOAD.test(title) || KARAOKE_UPLOAD.test(channel);
  const parts = title
    .replace(/[([{【].*?[)\]}】]/g, " ")
    .split(/\s[|•·]\s|\s\|\s?|\||\s[-–—]\s/)
    .map((p) => p.replace(NOISE, " "))
    .filter((p) => norm(p) && !(karaoke && channel && solid(p) === solid(channel)));
  // "Artist -Title-" and "Title: Artist" separators become spaces.
  return parts
    .join(" ")
    .replace(/\s*[-–—:"“”]+\s*/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

/** Words of a title's decoration that make it another recording than the studio one. */
const VERSIONS = new Set([
  "remix", "rmx", "mix", "refix", "rework", "bootleg", "flip", "dub", "club", "vip", "cypher", "reprise", "live", "version", "edit", "acoustic", "demo",
  "instrumental", "karaoke", "cover", "workout", "tribute", "medley", "extended", "unplugged", "session", "sped", "slowed", "rerecorded", "re", "orchestral", "piano",
]);

const FEAT = new Set(["feat", "ft", "featuring", "with"]);
/** Decorations of the studio recording itself. */
const NEUTRAL = new Set(["remaster", "remastered", "mono", "stereo", "single", "album", "original", "deluxe", "bonus", "track", "digital", "from", "the", "soundtrack", "theme", "song", "of", "and"]);
/** Words too common to tell artists apart. */
const SMALL = new Set(["the", "a", "an", "and", "of", "de", "la", "le", "les", "el", "los", "die", "der", "das"]);

/** Main title words (no "(feat. …)", "- Remastered"…), and the artist's. */
function words(s: string) {
  return norm(s)
    .split(" ")
    .filter((w) => w.length > 1 || /\d/.test(w));
}
const coreTitle = (title: string) => title.replace(/\s[-–—]\s.*$/, "").replace(/[([].*?[)\]]/g, "");
const covered = (want: string[], have: Set<string>) => (want.length ? want.filter((w) => have.has(w)).length / want.length : 0);

/**
 * How well a catalogue song matches a playlist track (0 = not it). Its whole
 * title and most of its artist's name must be in the track's words.
 */
type TrackInfo = Pick<PlaylistTrack, "title" | "artist" | "duration" | "recording">;
const trackWords = (track: TrackInfo) => new Set(words(track.artist ? `${track.title} ${track.artist}` : songWords(track.title, track.recording?.channel)));
const decorationOf = (meta: SongMeta) => words(meta.title.slice(coreTitle(meta.title).trim().length));

/**
 * The catalogue song is another recording than the one the track names: a
 * remix, a live take, a duet, someone's "(… Refix)".
 */
export function otherVersion(meta: SongMeta, track: TrackInfo): boolean {
  const have = trackWords(track);
  return decorationOf(meta).some((w) => !have.has(w) && !NEUTRAL.has(w) && !/^\d+$/.test(w));
}

export function matchScore(meta: SongMeta, track: TrackInfo): number {
  const have = trackWords(track);
  const title = covered(words(coreTitle(meta.title)), have);
  // "Simon & Garfunkel", "Bon Jovi": any of the main artist's words, not
  // counting "the" (The Chainsmokers aren't The Cure)…
  const named = words(meta.artist.split(/,| feat\.? | ft\.? | x /i)[0]);
  const artist = covered(named.some((w) => !SMALL.has(w)) ? named.filter((w) => !SMALL.has(w)) : named, have);
  if (title < 1 || artist < 0.5) return 0;
  // …and few extra words (another song with a shorter title also matches).
  const extra = [...have].filter((w) => !words(`${meta.title} ${meta.artist}`).includes(w)).length;
  let score = 100 - extra * 4 + artist * 20;
  // Another version of the song ("(Live at Wembley)", "- 2023 Remix"),
  // unless the track says so too: the studio recording is what's wanted.
  const decoration = decorationOf(meta);
  for (const w of decoration) if (VERSIONS.has(w) && !have.has(w)) score -= 40;
  // A duet version ("feat. Sarah McLachlan") the track doesn't name.
  if (decoration.some((w) => FEAT.has(w)) && ![...have].some((w) => FEAT.has(w))) score -= 25;
  // Any other decoration ("(Bent Collective)"): the plain title wins a near tie.
  else if (decoration.some((w) => !NEUTRAL.has(w) && !VERSIONS.has(w) && !have.has(w) && !/^\d+$/.test(w))) score -= 10;
  if (track.duration && meta.duration > 0) {
    const d = Math.abs(track.duration - meta.duration);
    score -= d < 20 ? 0 : d < 60 ? (d - 20) / 2 : 40; // karaoke uploads add intros
  }
  return Math.max(1, score);
}

/** The catalogue song for a track, or null. */
export function bestMatch(candidates: SongMeta[], track: Pick<PlaylistTrack, "title" | "artist" | "duration" | "recording">): SongMeta | null {
  let best: SongMeta | null = null;
  let top = 0;
  for (const m of candidates) {
    const s = matchScore(m, track);
    if (s > top) [best, top] = [m, s]; // ties: the catalogue's order (relevance)
  }
  return best;
}

/** What to search the catalogue for. */
export function catalogueQuery(track: Pick<PlaylistTrack, "title" | "artist" | "recording">): string {
  return track.artist ? `${track.artist} ${track.title}` : songWords(track.title, track.recording?.channel);
}

// ------------------------------------------------------------------- import

/** "checking": not looked at yet. */
export type TrackStatus = "checking" | "ready" | "no-lyrics" | "not-found" | "error";

/** A playlist track in the battle's song list. */
export interface PoolSong extends PlaylistTrack {
  status: TrackStatus;
  /** The catalogue song it was matched to. */
  meta?: SongMeta;
}

/** Where a battle's songs come from. */
export type SongPool =
  | { kind: "history" }
  | {
      kind: "playlist";
      source: SourceId;
      id: string;
      title: string;
      owner: string;
      thumbnail: string | null;
      songs: PoolSong[];
      /** Random order; otherwise (the default) top to bottom. */
      shuffle?: boolean;
    };

/** The songs a pool offers for rounds right now. */
export function poolSongs(pool: SongPool, history: SongMeta[], lyricsKnown: (id: string) => boolean): SongMeta[] {
  if (pool.kind === "history") return history.filter((h) => lyricsKnown(h.id));
  const seen = new Set<string>();
  return pool.songs.flatMap((s) => (s.status === "ready" && s.meta && !seen.has(s.meta.id) && seen.add(s.meta.id) ? [s.meta] : []));
}

/** Results of earlier checks, so a playlist opened again is ready at once. */
// v2: v1 lost the artist of videos on the artist's own channel.
const CACHE_KEY = "openkaraoke.tracks.v2";
/** Songs without lyrics may get some: look again after a week. */
const RECHECK_MS = 7 * 24 * 3600 * 1000;
type Cached = { status: TrackStatus; meta?: SongMeta; at: number };

function readCache(): Record<string, Cached> {
  try {
    return JSON.parse(localStorage.getItem(CACHE_KEY) ?? "{}");
  } catch {
    return {};
  }
}

function writeCache(key: string, c: Cached) {
  const all = readCache();
  all[key] = c;
  // Keep the newest 2000.
  const entries = Object.entries(all).sort((a, b) => b[1].at - a[1].at).slice(0, 2000);
  try {
    localStorage.setItem(CACHE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    /* storage full: it's only a cache */
  }
}

export function cachedTrack(source: SourceId, key: string, now = Date.now()): Cached | null {
  const c = readCache()[`${source}:${key}`];
  if (!c || c.status === "checking" || c.status === "error") return null;
  if (c.status !== "ready" && now - c.at > RECHECK_MS) return null;
  return c;
}

/** The catalogue allows about 20 searches a minute: space them out (tests set 0). */
export const pacing = { gapMs: 2500 };
let lastSearch = 0;
async function catalogue(query: string): Promise<SongMeta[]> {
  const wait = lastSearch + pacing.gapMs - Date.now();
  lastSearch = Math.max(Date.now(), lastSearch + pacing.gapMs);
  if (wait > 0) await new Promise((r) => setTimeout(r, wait));
  return api.searchSongs(query);
}

/** Lyrics check, as when adding a song by hand: LRCLIB, or USDB with an account. */
export type LyricsCheck = (meta: SongMeta) => Promise<"ok" | "none" | "offline">;

/**
 * Check one track: find it in the catalogue, then its lyrics. Network
 * failures give "error" (tried again next time); the rest is cached.
 */
export async function checkTrack(source: SourceId, track: PlaylistTrack, lyrics: LyricsCheck): Promise<Pick<PoolSong, "status" | "meta">> {
  const hit = cachedTrack(source, track.key);
  if (hit) return { status: hit.status, meta: hit.meta };
  let meta = track.known ?? null;
  if (!meta) {
    const query = catalogueQuery(track);
    let found: SongMeta[];
    try {
      found = await catalogue(query);
    } catch {
      return { status: "error" };
    }
    meta = bestMatch(found, track);
    // iTunes sometimes only has remixes and live takes of a song (Lady
    // Gaga's "Poker Face"): Deezer may have the original.
    if (!meta || otherVersion(meta, track)) {
      const more = await api.searchSongs(query, "deezer").catch(() => []);
      meta = bestMatch([...found, ...more], track);
    }
  }
  if (!meta) {
    writeCache(`${source}:${track.key}`, { status: "not-found", at: Date.now() });
    return { status: "not-found" };
  }
  const l = await lyrics(meta);
  if (l === "offline") return { status: "error", meta };
  const status: TrackStatus = l === "ok" ? "ready" : "no-lyrics";
  writeCache(`${source}:${track.key}`, { status, meta, at: Date.now() });
  return { status, meta };
}
