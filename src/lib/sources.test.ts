import { describe, expect, it } from "vitest";
import type { SongMeta, Video } from "./api";
import { rankOriginals, timedRecording } from "./sources";

const v = (id: string, title: string, channel: string, duration: number): Video => ({ id, title, channel, duration, views: null });

// What YouTube returned for this song (December 2026).
const monkey = { id: "itunes:7060451", title: "Monkey Gone to Heaven", artist: "Pixies", album: "Doolittle", duration: 175.333 } as SongMeta;
const monkeyResults = [
  v("XycBLF6kWuY", "The Pixies - Monkey Gone To Heaven", "Maik S.", 274),
  v("OncDlwNH9F0", "PIXIES - Monkey Gone to Heaven (Official Video)", "PixiesOfficial", 177),
  v("EHC9HE7vazI", "Pixies - Monkey Gone To Heaven (Official Video)", "4AD", 175),
  v("iQipNLZykE0", "Pixies - Monkey Gone To Heaven (Mark Goodier Session, 1990) [Official Audio]", "PixiesOfficial", 180),
  v("u3KyqTFCzXk", "the Pixies - Monkey Gone To Heaven 1989 HQ", "The Lonely Shepherd", 176),
  v("_XAnHHazPpU", "The Pixies - Monkey Gone To Heaven (Original 1989 CD Rip)", "nostalgiamusic", 177),
];

describe("rankOriginals", () => {
  it("doesn't pick a radio session, even an official one", () => {
    const ranked = rankOriginals(monkeyResults, monkey);
    expect(ranked[0].video.id).not.toBe("iQipNLZykE0");
    expect(ranked.findIndex((r) => r.video.id === "iQipNLZykE0")).toBeGreaterThan(2);
  });

  it("prefers the artist's own upload", () => {
    expect(rankOriginals(monkeyResults, monkey)[0].video.channel).toBe("PixiesOfficial");
  });

  it("puts the recording the UltraStar file is timed to first", () => {
    const ranked = rankOriginals(monkeyResults, monkey, "EHC9HE7vazI");
    expect(ranked[0]).toMatchObject({ video: { id: "EHC9HE7vazI" }, timed: true });
  });

  it("doesn't penalise words that belong to the song or the artist", () => {
    const radiohead = { title: "Creep", artist: "Radiohead", duration: 238 } as SongMeta;
    const ranked = rankOriginals([v("a", "Radiohead - Creep (Live at Glastonbury)", "x", 250), v("b", "Radiohead - Creep", "Radiohead", 238)], radiohead);
    expect(ranked[0].video.id).toBe("b");
    expect(ranked[0].score).toBeGreaterThan(40);
    const gaga = { title: "Radio Ga Ga", artist: "Queen", duration: 343 } as SongMeta;
    expect(rankOriginals([v("c", "Queen - Radio Ga Ga (Official Video)", "Queen Official", 343)], gaga)[0].score).toBeGreaterThan(40);
  });

  it("matches whole words only ('demo' isn't 'demons')", () => {
    const song = { title: "Demons", artist: "Imagine Dragons", duration: 177 } as SongMeta;
    const [a, b] = rankOriginals([v("a", "Imagine Dragons - Demons (Official Audio)", "ImagineDragons", 177), v("b", "Imagine Dragons - Demons (Demo)", "x", 177)], song);
    expect(a.video.id).toBe("a");
    expect(a.score - b.score).toBeGreaterThan(30);
  });
});

describe("timedRecording", () => {
  it("reads the video of USDB Syncer's #VIDEO tag", () => {
    expect(timedRecording("#TITLE:x\r\n#VIDEO:v=EHC9HE7vazI,co=cover.jpg,bg=bg.jpg\r\n: 0 1 0 a")).toBe("EHC9HE7vazI");
  });
  it("prefers the audio when the file names one", () => {
    expect(timedRecording("#VIDEO:a=abcdefghijk,v=EHC9HE7vazI")).toBe("abcdefghijk");
  });
  it("ignores plain video file names and missing tags", () => {
    expect(timedRecording("#VIDEO:Pixies - Monkey Gone To Heaven.mp4")).toBeNull();
    expect(timedRecording("#TITLE:x")).toBeNull();
  });
});
