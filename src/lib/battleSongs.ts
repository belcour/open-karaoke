/**
 * The songs of a team battle: "Sung recently", or a playlist. A playlist's
 * tracks are checked one by one in the background (found in the catalogue,
 * with lyrics); each one that passes can be dealt to a round at once, so a
 * battle can start long before the whole list is checked. Checking goes on
 * after a restart.
 */
import { lyricsStatus } from "./loader";
import { cachedTrack, checkTrack, sourceById, type PoolSong, type SourceId } from "./playlists";
import { suggestRecording } from "./prepare";
import { useTeams } from "./teams";

const poolKey = () => {
  const p = useTeams.getState().pool;
  return p.kind === "playlist" ? `${p.source}:${p.id}` : "history";
};

/** Songs come from "Sung recently". */
export function chooseHistory() {
  useTeams.getState().setPool({ kind: "history" });
}

/**
 * Songs come from a playlist (opened now). Tracks checked before are ready
 * at once; the others are checked in the background.
 */
export async function choosePlaylist(source: SourceId, id: string) {
  const { info, tracks } = await sourceById(source).open(id);
  const seen = new Set<string>();
  const songs: PoolSong[] = tracks
    .filter((t) => !seen.has(t.key) && seen.add(t.key))
    .map((t) => {
      const hit = cachedTrack(source, t.key);
      return { ...t, status: hit?.status ?? "checking", meta: hit?.meta };
    });
  // The same playlist again (e.g. to update it): keep its shuffle setting.
  const prev = useTeams.getState().pool;
  const shuffle = prev.kind === "playlist" && prev.source === source && prev.id === info.id ? prev.shuffle : undefined;
  useTeams.getState().setPool({ kind: "playlist", source, id: info.id, title: info.title, owner: info.owner, thumbnail: info.thumbnail, songs, shuffle });
  for (const s of songs) if (s.meta) suggestRecording(s.meta.id, s.recording);
  void checkPool();
}

/** Check the tracks that failed for network reasons again. */
export function retryFailed() {
  const { pool, updatePoolSong } = useTeams.getState();
  if (pool.kind !== "playlist") return;
  for (const s of pool.songs) if (s.status === "error") updatePoolSong(s.key, { status: "checking" });
  void checkPool();
}

let checking: string | null = null;

/** Check the playlist's unchecked tracks, in order, until done or the list changes. */
export async function checkPool() {
  const key = poolKey();
  if (checking === key) return;
  checking = key;
  try {
    for (;;) {
      const pool = useTeams.getState().pool;
      if (pool.kind !== "playlist" || poolKey() !== key) return;
      const next = pool.songs.find((s) => s.status === "checking");
      if (!next) return;
      const result = await checkTrack(pool.source, next, lyricsStatus);
      if (poolKey() !== key) return; // another list was picked meanwhile
      useTeams.getState().updatePoolSong(next.key, result);
      if (result.meta) suggestRecording(result.meta.id, next.recording);
    }
  } finally {
    if (checking === key) checking = null;
  }
}

/** At startup: offer the playlist's videos as recordings, and finish checking. */
export function resumeBattleSongs() {
  const { pool, updatePoolSong } = useTeams.getState();
  if (pool.kind !== "playlist") return;
  for (const s of pool.songs) {
    // Skipped tracks whose result is no longer kept (a week old, or from an
    // older version of the matching): check them again.
    if ((s.status === "not-found" || s.status === "no-lyrics") && !cachedTrack(pool.source, s.key)) updatePoolSong(s.key, { status: "checking", meta: undefined });
    else if (s.meta) suggestRecording(s.meta.id, s.recording);
  }
  void checkPool();
}
