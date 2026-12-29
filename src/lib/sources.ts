import type { SongMeta, Video } from "./api";

const norm = (s: string) =>
  s
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[̀-ͯ]/g, "")
    .replace(/[^a-z0-9 ]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();

/** Core title words, ignoring "(feat. …)" / "- Remastered" style decorations. */
function titleWords(title: string): string[] {
  const core = title.replace(/\s[-–—]\s.*$/, "").replace(/[([].*?[)\]]/g, "");
  return norm(core)
    .split(" ")
    .filter((w) => w.length > 1);
}

function hasAny(text: string, words: string[]) {
  return words.some((w) => text.includes(w));
}

// Versions that are not the song as recorded.
const ALTERED = ["slowed", "sped up", "speed up", "nightcore", "8d", "reverb", "remix", "bass boosted", "lofi", "lo fi", "mashup", "1 hour", "loop", "tiktok", "chipmunk"];
const PERFORMED = [
  "cover", "live", "piano", "guitar", "acoustic", "orchestra", "violin", "cello", "ukulele", "drum", "tutorial", "lesson", "how to", "reaction", "music box", "marimba", "8 bit", "8bit",
];
/** Other recordings by the artist themselves (whole words: "demo" isn't "demons"). */
const OTHER_TAKES = ["session", "sessions", "bbc", "peel", "radio", "demo", "unplugged", "rehearsal", "concert", "in studio", "mtv"];
const hasWord = (t: string, w: string) => ` ${t} `.includes(` ${w} `);

/**
 * The YouTube recording an UltraStar file is timed to, from its
 * `#VIDEO:a=…,v=…` tag (USDB Syncer's format: `a` is the audio, `v` the
 * video, which is also the audio when there is no `a`).
 */
export function timedRecording(txt: string): string | null {
  const tag = txt.match(/^#VIDEO:(.*)$/im)?.[1] ?? "";
  const field = (k: string) => tag.match(new RegExp(`(?:^|,)\\s*${k}=([\\w-]{11})(?:,|\\s*$)`))?.[1] ?? null;
  return field("a") ?? field("v");
}

export interface Ranked {
  video: Video;
  score: number;
  /** The recording the song's UltraStar file is timed to. */
  timed?: boolean;
}

function common(v: Video, song: SongMeta) {
  const t = norm(v.title);
  const songTitle = norm(song.title);
  const words = titleWords(song.title);
  const matched = words.filter((w) => t.includes(w)).length / Math.max(1, words.length);
  let score = matched * 40;
  if (hasAny(t, norm(song.artist).split(" ").filter((w) => w.length > 2))) score += 10;
  // The artist's own channel, or YouTube's "Artist - Topic" album upload.
  const channel = norm(v.channel ?? "");
  const artist = norm(song.artist).replace(/ /g, "");
  if (artist.length > 2 && (channel.replace(/ /g, "").includes(artist) || / topic$|vevo$/.test(channel))) score += 15;
  for (const w of ALTERED) if (t.includes(w) && !songTitle.includes(w)) score -= 60;
  for (const w of PERFORMED) if (t.includes(w) && !songTitle.includes(w)) score -= 35;
  // Not when the word is the song's or artist's own ("Radio Ga Ga", Radiohead).
  const own = `${songTitle} ${norm(song.artist)}`;
  // Another take is as wrong as a remix for timed lyrics: below any album upload.
  for (const w of OTHER_TAKES) if (hasWord(t, w) && !own.includes(w)) score -= 60;
  if (v.duration && song.duration > 0) {
    const d = Math.abs(v.duration - song.duration);
    score -= d < 4 ? 0 : d < 15 ? (d - 4) * 1.5 : d < 40 ? 16 + (d - 15) * 2 : 80;
  }
  if (v.duration && v.duration > 15 * 60) score -= 100;
  return { t, score };
}

/**
 * Best recordings first. `timed`: the recording the song's UltraStar file
 * was timed to (if any): it goes first, so the file plays in sync.
 * `suggested`: one the user picked (their playlist's video): a bonus.
 */
export function rankOriginals(videos: Video[], song: SongMeta, timed: string | null = null, suggested: string | null = null): Ranked[] {
  return dedupe(videos)
    .map((video) => {
      if (video.id === timed) return { video, score: 1000, timed: true };
      let { t, score } = common(video, song);
      // The video from the user's playlist: preferred, unless it's the
      // wrong kind (a karaoke version has no vocals to separate).
      if (video.id === suggested) score += 15;
      if (t.includes("official audio")) score += 25;
      else if (t.includes("official")) score += 10;
      if (t.includes("audio")) score += 5;
      // The AI needs the real vocal mix, and lyrics are timed to the original.
      if (hasAny(t, ["instrumental", "karaoke", "backing track", "no vocals", "acapella", "a cappella"])) score -= 80;
      if (t.includes("lyrics") || t.includes("lyric video")) score += 3; // usually the exact album audio
      if (t.includes("music video")) score -= 5; // videos often have intros/outros
      return { video, score };
    })
    .sort((a, b) => b.score - a.score);
}

function dedupe(videos: Video[]): Video[] {
  const seen = new Set<string>();
  return videos.filter((v) => (seen.has(v.id) ? false : (seen.add(v.id), true)));
}
