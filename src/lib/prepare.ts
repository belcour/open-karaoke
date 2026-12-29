/**
 * Background preparation: while the user is on the main page, songs in
 * "Sung recently" that aren't separated yet are downloaded and separated one
 * at a time into the stem cache, so they start instantly and nothing heavy
 * runs while singing. All work pauses on the stage and in the Voice Lab.
 *
 * The one exception is a team battle's next song (`prepareAhead`): it is
 * prepared while the current round is sung, on a few CPU threads, so the
 * next round starts at once.
 */
import { api, errorText, onStemsError, onStemsProgress, onStemsReady, type SongMeta, type Video } from "./api";
import { libraryEntry, saveToLibrary } from "./library";
import { rankOriginals, timedRecording, type Ranked } from "./sources";
import { useStore } from "./store";

const st = () => useStore.getState();

/** Songs that failed this session; not retried until restart. */
const failed = new Set<string>();
/** Source id of the background job we started and are waiting on. */
let inFlight: string | null = null;
let pumping = false;
let disabled = false;
/** Downloads in progress, so opening the same song joins instead of racing. */
const downloads = new Map<string, Promise<string>>();

/** Screens where nobody is singing, so heavy work may run. */
const idleView = (v: string) => v === "search" || v === "teams";
const onMainPage = () => idleView(st().view);

/** Find and rank recordings of the original song on YouTube. */
export async function searchOriginals(meta: SongMeta): Promise<Ranked[] | null> {
  const settle = <T,>(p: Promise<T>) => p.catch(() => null);
  const q = `${meta.artist} ${meta.title.replace(/\s*[([].*?[)\]]/g, "")}`;
  const [official, plain, timed] = await Promise.all([settle(api.ytSearch(`${q} official audio`, 8)), settle(api.ytSearch(`${q} audio`, 6)), usdbRecording(meta)]);
  if (!official && !plain) return null;
  const suggested = suggestions.get(meta.id) ?? null;
  const found = [...(official ?? []), ...(plain ?? []), ...(suggested ? [suggested] : [])];
  // The recording the UltraStar file is timed to plays in sync with it:
  // look it up when the searches missed it.
  if (timed && !found.some((v) => v.id === timed)) {
    const v = (await settle(api.ytSearch(timed, 1)))?.find((v) => v.id === timed);
    if (v) found.push(v);
  }
  return rankOriginals(found, meta, timed, suggested?.id ?? null);
}

/** Recordings that came with a song (its video in a playlist), by song id. */
const suggestions = new Map<string, Video>();

/** Offer `video` as a recording of the song when its recordings are searched. */
export function suggestRecording(songId: string, video: Video | null | undefined) {
  if (video) suggestions.set(songId, video);
}

/** The YouTube recording of the song's UltraStar file (with a USDB account), if it names one. */
async function usdbRecording(meta: SongMeta): Promise<string | null> {
  const account = await api.usdbAccount().catch(() => null);
  if (!account) return null;
  const song = await api.usdbFind(meta).catch(() => null);
  return song ? timedRecording(song.txt) : null;
}

/** Download a recording, sharing any download of it already under way. */
export function download(videoId: string): Promise<string> {
  let p = downloads.get(videoId);
  if (!p) {
    p = api.ytDownload(videoId).finally(() => downloads.delete(videoId));
    downloads.set(videoId, p);
  }
  return p;
}

function songForSource(sourceId: string): SongMeta | undefined {
  return st().history.find((m) => libraryEntry(m.id)?.sourceId === sourceId);
}

async function nextCandidate(): Promise<SongMeta | null> {
  const history = st().history.filter((m) => !failed.has(m.id));
  const sources = history.map((m) => libraryEntry(m.id)?.sourceId).filter((s): s is string => !!s);
  const cached = new Set(sources.length ? await api.stemsCached(sources).catch(() => sources) : []);
  return history.find((m) => {
    const src = libraryEntry(m.id)?.sourceId;
    return !(src && cached.has(src));
  }) ?? null;
}

/** Songs that couldn't be prepared this session (no recording found, download failed…). */
export function prepareFailed(songId: string): boolean {
  return failed.has(songId);
}

/**
 * "started": wait for its event. "next": try another (done already, or
 * failed). "stop": not now. `lookahead` runs even while singing.
 */
async function prepareOne(meta: SongMeta, lookahead = false): Promise<"started" | "next" | "stop"> {
  const allowed = lookahead ? () => true : onMainPage;
  const entry = libraryEntry(meta.id);
  let originals = entry?.originals ?? [];
  let sourceId = entry?.sourceId || originals[0]?.video.id;
  if (!sourceId) {
    const found = await searchOriginals(meta);
    if (!found) return "stop"; // offline: try again later
    originals = found.slice(0, 6);
    sourceId = originals[0]?.video.id;
    if (!sourceId) {
      failed.add(meta.id);
      return "next";
    }
  }
  if (!allowed()) return "stop";

  st().set({ preparing: { songId: meta.id, fraction: 0 } });
  let path: string;
  try {
    path = await download(sourceId);
  } catch {
    failed.add(meta.id);
    st().set({ preparing: null });
    return "next";
  }
  saveToLibrary(meta.id, { sourceId, sourcePath: path, originals });
  if (!allowed()) {
    st().set({ preparing: null });
    return "stop";
  }

  try {
    const started = await api.stemsPrepare(path, sourceId, lookahead);
    if (!started) {
      st().set({ preparing: null, stemsVersion: st().stemsVersion + 1 });
      return "next";
    }
    inFlight = sourceId;
    return "started";
  } catch (e) {
    const msg = errorText(e);
    if (msg === "busy") {
      // Another separation is running (e.g. a song the user just left);
      // its "stems://ready" brings us back here.
      if (st().preparing?.songId === meta.id) st().set({ preparing: null });
      return "stop";
    }
    st().set({ preparing: null });
    if (msg.includes("isn't available")) disabled = true;
    failed.add(meta.id);
    return "next";
  }
}

/**
 * Get a team battle's next song ready while the current round is sung.
 * Resolves to "ready" (already separated), "started", "busy" (the current
 * song is still being separated, or another job runs: try again later) or
 * "failed" (it can't be prepared: skip it).
 */
export async function prepareAhead(meta: SongMeta): Promise<"ready" | "started" | "busy" | "failed"> {
  if (failed.has(meta.id)) return "failed";
  const src = libraryEntry(meta.id)?.sourceId;
  if (src && (await api.stemsCached([src]).catch(() => [] as string[])).length) return "ready";
  if (inFlight && inFlight === src) return "started";
  const r = await prepareOne(meta, true);
  if (r === "started") return "started";
  if (failed.has(meta.id)) return "failed";
  // "next" without failing: it was cached meanwhile. "stop": busy or offline.
  return r === "next" ? "ready" : "busy";
}

/** Prepare the next song if the main page is showing and nothing is running. */
export async function pump() {
  if (pumping || inFlight || disabled || !onMainPage()) return;
  pumping = true;
  try {
    while (onMainPage() && !disabled) {
      const next = await nextCandidate();
      if (!next) break;
      const r = await prepareOne(next);
      if (r !== "next") break;
    }
  } finally {
    pumping = false;
  }
}

function finished(sourceId: string) {
  if (inFlight === sourceId) inFlight = null;
  const p = st().preparing;
  if (p && libraryEntry(p.songId)?.sourceId === sourceId) st().set({ preparing: null });
}

/** Wire up background preparation. Call once at startup; returns cleanup. */
export function startPreparing() {
  const progress = onStemsProgress(({ id, fraction }) => {
    const song = songForSource(id);
    if (song) st().set({ preparing: { songId: song.id, fraction } });
  });
  const ready = onStemsReady(({ id }) => {
    finished(id);
    st().set({ stemsVersion: st().stemsVersion + 1 });
    void pump();
  });
  const error = onStemsError(({ id }) => {
    const song = songForSource(id);
    if (song) failed.add(song.id);
    finished(id);
    void pump();
  });
  const unsubscribe = useStore.subscribe((s, prev) => {
    if (s.view !== prev.view) {
      // Heavy work waits while singing so it can't cause audio glitches.
      void api.backgroundPause(!idleView(s.view)).catch(() => {});
      if (idleView(s.view)) {
        // A job may have been cancelled while we were away (a new song
        // needed the model); the backend says "busy" if it is still going.
        inFlight = null;
        void pump();
      }
    } else if (s.history !== prev.history) {
      void pump();
    }
  });
  void api.backgroundPause(!idleView(st().view)).catch(() => {});
  void pump();
  return () => {
    unsubscribe();
    for (const un of [progress, ready, error]) void un.then((f) => f());
  };
}
