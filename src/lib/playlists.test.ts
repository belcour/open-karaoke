import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { SongMeta, Video } from "./api";
import { bestMatch, cachedTrack, checkTrack, deezerPlaylistId, matchScore, otherVersion, pacing, poolSongs, songWords, youtubePlaylistId, type PlaylistTrack, type PoolSong } from "./playlists";

const meta = (artist: string, title: string, duration = 240, id = `${artist}-${title}`): SongMeta => ({ id, artist, title, duration, album: "", artwork: null, year: null, explicit: false });
const yt = (title: string, channel = "KaraFun Karaoke", duration: number | null = 250): PlaylistTrack => ({
  key: title,
  title,
  artist: null,
  duration,
  recording: { id: "abcdefghijk", title, channel, duration, views: null } as Video,
});

describe("youtubePlaylistId", () => {
  it("reads YouTube and YouTube Music links", () => {
    expect(youtubePlaylistId("https://www.youtube.com/playlist?list=PLpRfiUwzA41BvosYGpHXvX3EDI9YUb5JV")).toBe("PLpRfiUwzA41BvosYGpHXvX3EDI9YUb5JV");
    expect(youtubePlaylistId("https://www.youtube.com/watch?v=p1r1DHgYm9Y&list=PLpRfiUwzA41BvosYGpHXvX3EDI9YUb5JV&index=2")).toBe("PLpRfiUwzA41BvosYGpHXvX3EDI9YUb5JV");
    expect(youtubePlaylistId("https://music.youtube.com/playlist?list=OLAK5uy_kBx7wVhrQ6NWW1nlNJLs6Bmc9Q8zUC4ig")).toBe("OLAK5uy_kBx7wVhrQ6NWW1nlNJLs6Bmc9Q8zUC4ig");
  });
  it("accepts a bare playlist id, also with YouTube's VL prefix", () => {
    expect(youtubePlaylistId("  PLLFS4jqFaVsDdfQI_MwsTtoiWa8sfXCAv ")).toBe("PLLFS4jqFaVsDdfQI_MwsTtoiWa8sfXCAv");
    expect(youtubePlaylistId("VLPLLFS4jqFaVsDdfQI_MwsTtoiWa8sfXCAv")).toBe("PLLFS4jqFaVsDdfQI_MwsTtoiWa8sfXCAv");
  });
  it("reads Liked videos and Watch later links (opened with the user's account)", () => {
    expect(youtubePlaylistId("https://www.youtube.com/playlist?list=LL")).toBe("LL");
    expect(youtubePlaylistId("https://www.youtube.com/watch?v=p1r1DHgYm9Y&list=WL&index=3")).toBe("WL");
    expect(youtubePlaylistId("https://www.youtube.com/playlist?list=LLx")).toBeNull();
  });
  it("leaves search words and video links alone", () => {
    expect(youtubePlaylistId("karaoke party hits")).toBeNull();
    expect(youtubePlaylistId("https://www.youtube.com/watch?v=p1r1DHgYm9Y")).toBeNull();
  });
});

describe("deezerPlaylistId", () => {
  it("reads deezer.com links, with or without a language", () => {
    expect(deezerPlaylistId("https://www.deezer.com/fr/playlist/1109890291?utm_source=deezer")).toBe("1109890291");
    expect(deezerPlaylistId("https://www.deezer.com/playlist/53362031")).toBe("53362031");
    expect(deezerPlaylistId("https://deezer.com/pt-br/playlist/908622995")).toBe("908622995");
  });
  it("passes shared links on as they are (the backend follows them)", () => {
    expect(deezerPlaylistId("https://link.deezer.com/s/31aBcDeFgHiJ")).toBe("https://link.deezer.com/s/31aBcDeFgHiJ");
  });
  it("takes long bare numbers as ids, short ones as searches", () => {
    expect(deezerPlaylistId(" 1109890291 ")).toBe("1109890291");
    expect(deezerPlaylistId("1999")).toBeNull();
    expect(deezerPlaylistId("https://www.deezer.com/fr/album/302127")).toBeNull();
    expect(deezerPlaylistId("https://evil.example/playlist/123456")).toBeNull();
  });
});

describe("songWords", () => {
  // Real titles from YouTube karaoke playlists.
  it.each([
    ["It Must Have Been Love - Roxette | Karaoke Version | KaraFun", "KaraFun Karaoke", "It Must Have Been Love Roxette"],
    ["Bon Jovi -Livin' On A Prayer- Karaoke", "", "Bon Jovi Livin' On A Prayer"],
    ["Your Love: The Outfield | Karaoke with lyrics", "Stingray Karaoke", "Your Love The Outfield"],
    ['I Melt With You in the Style of "Modern English" karaoke video', "", "I Melt With You Modern English"],
    ["(I Just) Died In Your Arms Karaoke Cutting Crew - You Sing The Hits", "YouSingTheHits", "Died In Your Arms Cutting Crew"],
    ["Foreigner - I Want To Know What Love Is (Karaoke Version)", "Sing King", "Foreigner I Want To Know What Love Is"],
    ["The Buggles - Video Killed The Radio Star (Official Music Video)", "", "The Buggles Video Killed The Radio Star"],
    // On the artist's own channel: the artist stays.
    ["Teddy Swims - Bad Dreams (Official Music Video)", "Teddy Swims", "Teddy Swims Bad Dreams"],
    ["Gorillaz - Clint Eastwood (Official Video)", "Gorillaz", "Gorillaz Clint Eastwood"],
  ])("%s", (title, channel, expected) => {
    expect(songWords(title, channel)).toBe(expected);
  });
});

describe("bestMatch", () => {
  it("picks the song, not a remix or a live take", () => {
    const track = yt("Oasis - Wonderwall (Karaoke Version)", "Sing King", 291);
    const live = meta("Oasis", "Wonderwall (Live at Wembley Stadium, July 2000)", 286);
    const remix = meta("Oasis", "Wonderwall (2023 Remix)", 289);
    const studio = meta("Oasis", "Wonderwall (Remastered)", 262);
    expect(bestMatch([live, remix, studio], track)).toBe(studio);
  });

  it("doesn't take another artist sharing 'The' (The Chainsmokers aren't The Cure)", () => {
    const track = yt("The Cure - Love Song (karaoke)", "Izalco72", 197);
    expect(bestMatch([meta("The Chainsmokers", "The Cure", 218)], track)).toBeNull();
    expect(bestMatch([meta("The Chainsmokers", "The Cure", 218), meta("The Cure", "Love Song (Live)", 204)], track)?.artist).toBe("The Cure");
  });

  it("tells another version from the song itself", () => {
    const track = yt("Gorillaz - Clint Eastwood (Official Video)", "Gorillaz", 267);
    expect(otherVersion(meta("Gorillaz", "Clint Eastwood (Ed Case / Sweetie Irie Refix)"), track)).toBe(true);
    expect(otherVersion(meta("Gorillaz", "Clint Eastwood"), track)).toBe(false);
    expect(otherVersion(meta("Gorillaz", "Clint Eastwood (2021 Remaster)"), track)).toBe(false);
    // The plain song wins even when the video is much shorter than the album track.
    expect(bestMatch([meta("Gorillaz", "Clint Eastwood (Ed Case / Sweetie Irie Refix)", 221), meta("Gorillaz", "Clint Eastwood", 340)], track)?.title).toBe("Clint Eastwood");
  });

  it("prefers the plain recording over a duet or a remixer's credit", () => {
    const track = yt("Cyndi Lauper - Time After Time (Karaoke Version)", "Sing King", 292);
    const studio = meta("Cyndi Lauper", "Time After Time", 241);
    expect(bestMatch([meta("Cyndi Lauper", "Time After Time (feat. Sarah McLachlan)", 257), meta("Cyndi Lauper", "Time After Time (Bent Collective)", 250), studio], track)).toBe(studio);
  });

  it("needs the whole title: a song with a longer title isn't it", () => {
    const track = yt("Roxanne - The Police | Karaoke Version | KaraFun", "KaraFun Karaoke", 208);
    expect(matchScore(meta("The Police", "Roxanne"), track)).toBeGreaterThan(0);
    expect(matchScore(meta("The Police", "Roxanne's Song"), track)).toBe(0);
    expect(matchScore(meta("Sting", "Roxanne"), track)).toBe(0);
  });

  it("uses the artist when the source gives it apart (Deezer, Spotify)", () => {
    const track: PlaylistTrack = { key: "1", title: "Lovesong", artist: "The Cure", duration: 209, recording: null };
    expect(bestMatch([meta("Adele", "Lovesong"), meta("The Cure", "Lovesong", 209)], track)?.artist).toBe("The Cure");
  });
});

describe("poolSongs", () => {
  it("offers the ready tracks once each, in playlist order", () => {
    const a = meta("A", "One");
    const b = meta("B", "Two");
    const songs: PoolSong[] = [
      { ...yt("x"), key: "1", status: "ready", meta: a },
      { ...yt("y"), key: "2", status: "checking" },
      { ...yt("z"), key: "3", status: "no-lyrics", meta: b },
      { ...yt("w"), key: "4", status: "ready", meta: a }, // the same song twice
      { ...yt("v"), key: "5", status: "ready", meta: b },
    ];
    const pool = { kind: "playlist" as const, source: "youtube" as const, id: "PLx", title: "t", owner: "o", thumbnail: null, songs };
    expect(poolSongs(pool, [], () => false)).toEqual([a, b]);
  });
  it("uses the recent songs with lyrics for “Sung recently”", () => {
    const a = meta("A", "One");
    const b = meta("B", "Two");
    expect(poolSongs({ kind: "history" }, [a, b], (id) => id === b.id)).toEqual([b]);
  });
});

describe("checkTrack", () => {
  let searches = 0;
  beforeEach(() => {
    localStorage.clear();
    searches = 0;
    pacing.gapMs = 0;
    mockIPC((cmd) => {
      if (cmd === "search_songs") {
        searches++;
        return [meta("Roxette", "It Must Have Been Love", 260)];
      }
      throw `unexpected ${cmd}`;
    });
  });
  afterEach(() => {
    clearMocks();
  });
  const track = yt("It Must Have Been Love - Roxette | Karaoke Version | KaraFun", "KaraFun Karaoke", 271);

  it("finds the song and its lyrics, and remembers it", async () => {
    const r = await checkTrack("youtube", track, async () => "ok");
    expect(r).toMatchObject({ status: "ready", meta: { artist: "Roxette" } });
    expect(cachedTrack("youtube", track.key)?.status).toBe("ready");
    // Opened again: no new search.
    await checkTrack("youtube", track, async () => "ok");
    expect(searches).toBe(1);
  });

  it("skips songs without lyrics, and looks again a week later", async () => {
    expect((await checkTrack("youtube", track, async () => "none")).status).toBe("no-lyrics");
    expect(cachedTrack("youtube", track.key)?.status).toBe("no-lyrics");
    expect(cachedTrack("youtube", track.key, Date.now() + 8 * 24 * 3600 * 1000)).toBeNull();
  });

  it("tries again later when offline (nothing cached)", async () => {
    expect((await checkTrack("youtube", track, async () => "offline")).status).toBe("error");
    expect(cachedTrack("youtube", track.key)).toBeNull();
  });

  it("asks Deezer when iTunes only has remixes (Lady Gaga's Poker Face)", async () => {
    clearMocks();
    const catalogues: (string | null)[] = [];
    mockIPC((cmd, args) => {
      const { catalogue } = args as { catalogue: string | null };
      catalogues.push(catalogue);
      if (cmd !== "search_songs") throw `unexpected ${cmd}`;
      return catalogue === "deezer"
        ? [meta("Lady Gaga", "Poker Face", 237, "deezer:1")]
        : [meta("Lady Gaga", "Poker Face (Glam As You Radio Mix)", 229), meta("Lady Gaga", "Poker Face (Dave Audé Edit)", 230)];
    });
    const video = yt("Lady Gaga - Poker Face (Official Music Video)", "Lady Gaga", 214);
    const r = await checkTrack("youtube", video, async () => "ok");
    expect(r.meta?.id).toBe("deezer:1");
    expect(catalogues).toEqual([null, "deezer"]);
  });

  it("doesn't ask Deezer when iTunes has the song", async () => {
    await checkTrack("youtube", track, async () => "ok");
    expect(searches).toBe(1);
  });

  it("takes a Deezer track's song as it is: no catalogue search", async () => {
    const song = meta("Daft Punk", "One More Time", 320, "deezer:3135553");
    const known: PlaylistTrack = { key: song.id, title: song.title, artist: song.artist, duration: 320, recording: null, known: song };
    expect(await checkTrack("deezer", known, async () => "ok")).toEqual({ status: "ready", meta: song });
    expect(searches).toBe(0);
    expect((await checkTrack("deezer", { ...known, key: "other", known: meta("X", "Y", 200, "deezer:1") }, async () => "none")).status).toBe("no-lyrics");
  });

  it("says when the catalogue doesn't have it", async () => {
    const other = yt("My Own Worst Enemy - Lit | Karaoke Version | KaraFun");
    expect((await checkTrack("youtube", other, async () => "ok")).status).toBe("not-found");
  });
});
