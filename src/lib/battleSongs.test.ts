import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { SongMeta } from "./api";

// Lyrics: every song has some, except "Lit" ones.
vi.mock("./loader", () => ({ lyricsKnown: () => false, openSong: vi.fn(), lyricsStatus: async (m: SongMeta) => (m.artist === "Lit" ? "none" : "ok") }));

const { choosePlaylist, chooseHistory } = await import("./battleSongs");
const { pacing } = await import("./playlists");
const { useTeams } = await import("./teams");

const meta = (artist: string, title: string): SongMeta => ({ id: `itunes:${artist}-${title}`, artist, title, album: "", duration: 240, artwork: null, year: null, explicit: false });
const video = (id: string, title: string) => ({ id, title, channel: "KaraFun Karaoke", duration: 245, views: null });

/** The fake catalogue: whatever the search words name. */
const CATALOGUE = [meta("Roxette", "It Must Have Been Love"), meta("The Police", "Roxanne"), meta("Lit", "My Own Worst Enemy")];
let commands: string[];

beforeEach(() => {
  localStorage.clear();
  pacing.gapMs = 0;
  commands = [];
  useTeams.setState({ pool: { kind: "history" }, deck: [] });
  mockIPC((cmd, args) => {
    commands.push(cmd);
    if (cmd === "yt_playlist")
      return {
        info: { id: (args as { id: string }).id, title: "80s party", owner: "Someone", count: 4, thumbnail: null },
        videos: [
          video("aaaaaaaaaaa", "It Must Have Been Love - Roxette | Karaoke Version | KaraFun"),
          video("bbbbbbbbbbb", "Roxanne - The Police | Karaoke Version | KaraFun"),
          video("ccccccccccc", "My Own Worst Enemy - Lit | Karaoke Version | KaraFun"),
          video("ddddddddddd", "Some Unknown Band - Nobody Knows This | Karaoke"),
          video("aaaaaaaaaaa", "It Must Have Been Love - Roxette | Karaoke Version | KaraFun"), // listed twice
        ],
      };
    if (cmd === "deezer_playlist")
      return {
        info: { id: "1109890291", title: "Party", owner: "Someone", count: 2, thumbnail: null },
        tracks: [{ ...meta("Daft Punk", "One More Time"), id: "deezer:3135553" }, { ...meta("Lit", "My Own Worst Enemy"), id: "deezer:1" }],
      };
    if (cmd === "search_songs") {
      const q = (args as { query: string }).query.toLowerCase();
      return CATALOGUE.filter((m) => q.includes(m.title.toLowerCase()));
    }
    throw `unexpected ${cmd}`;
  });
});
afterEach(() => clearMocks());

/** Wait until the background check has gone through every track. */
async function checked() {
  for (let i = 0; i < 100; i++) {
    const p = useTeams.getState().pool;
    if (p.kind === "playlist" && p.songs.every((s) => s.status !== "checking")) return p;
    await new Promise((r) => setTimeout(r, 5));
  }
  throw new Error("still checking");
}

it("opens a playlist and checks its tracks in the background", async () => {
  await choosePlaylist("youtube", "PLtest1234567");
  const pool = await checked();
  expect(pool).toMatchObject({ title: "80s party", owner: "Someone" });
  expect(pool.songs.map((s) => s.status)).toEqual(["ready", "ready", "no-lyrics", "not-found"]);
  expect(useTeams.getState().songs().map((m) => m.title)).toEqual(["It Must Have Been Love", "Roxanne"]);
});

it("opens a Deezer playlist: its tracks are songs already, only lyrics are checked", async () => {
  await choosePlaylist("deezer", "https://www.deezer.com/fr/playlist/1109890291");
  const pool = await checked();
  expect(pool).toMatchObject({ source: "deezer", id: "1109890291", title: "Party" });
  expect(pool.songs.map((s) => s.status)).toEqual(["ready", "no-lyrics"]); // Lit has no lyrics here
  expect(useTeams.getState().songs().map((m) => m.id)).toEqual(["deezer:3135553"]);
  expect(commands).not.toContain("search_songs");
});

it("is ready at once the second time (results are kept)", async () => {
  await choosePlaylist("youtube", "PLtest1234567");
  await checked();
  chooseHistory();
  commands = [];
  await choosePlaylist("youtube", "PLtest1234567");
  const pool = useTeams.getState().pool;
  expect(pool.kind === "playlist" && pool.songs.filter((s) => s.status === "ready").length).toBe(2);
  expect(commands).toEqual(["yt_playlist"]); // no catalogue searches this time
});

it("stops checking when another song list is picked", async () => {
  await choosePlaylist("youtube", "PLtest1234567");
  chooseHistory();
  await new Promise((r) => setTimeout(r, 50));
  expect(useTeams.getState().pool).toEqual({ kind: "history" });
});
