import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SongMeta } from "./api";

// The battle logic without the rest of the app: songs always have lyrics,
// opening a song does nothing, and the scores are whatever a test sets.
const scores = vi.hoisted(() => ({ blue: 0 as number | null, red: 0 as number | null }));
vi.mock("./loader", () => ({ lyricsKnown: () => true, openSong: vi.fn() }));
vi.mock("./melody", () => ({ playerScore: (i: number) => (i === 0 ? scores.blue : scores.red) }));
vi.mock("./prepare", () => ({ prepareAhead: vi.fn(async () => "ready"), prepareFailed: () => false }));

const { dealDeck, useTeams } = await import("./teams");
const { useStore } = await import("./store");

const song = (id: string) => ({ id, title: `Song ${id}`, artist: "Artist" }) as SongMeta;
const songs = (...ids: string[]) => ids.map(song);
const ids = (ms: SongMeta[]) => ms.map((m) => m.id);

/** A seeded random (mulberry32), so shuffles repeat. */
function seeded(seed: number) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

describe("dealDeck", () => {
  const base = { deck: [] as string[], played: [] as string[], current: null, lastSongId: null };

  it("deals every song once", () => {
    const { deck, restarted } = dealDeck({ ...base, songs: songs("a", "b", "c", "d") }, seeded(1));
    expect(ids(deck).sort()).toEqual(["a", "b", "c", "d"]);
    expect(restarted).toBe(false);
  });

  it("is repeatable with the same random numbers", () => {
    const input = { ...base, songs: songs("a", "b", "c", "d", "e") };
    expect(ids(dealDeck(input, seeded(7)).deck)).toEqual(ids(dealDeck(input, seeded(7)).deck));
  });

  it("keeps the saved order, dropping songs that can't be sung any more", () => {
    const { deck } = dealDeck({ ...base, songs: songs("a", "b", "c"), deck: ["c", "x", "a", "b"] });
    expect(ids(deck)).toEqual(["c", "a", "b"]);
  });

  it("never deals the song on now", () => {
    const { deck } = dealDeck({ ...base, songs: songs("a", "b", "c"), deck: ["a", "b", "c"], current: "a" });
    expect(ids(deck)).toEqual(["b", "c"]);
  });

  it("adds new songs without disturbing the rest of the order", () => {
    const { deck } = dealDeck({ ...base, songs: songs("a", "b", "c", "new"), deck: ["c", "a", "b"] }, seeded(3));
    expect(ids(deck).filter((id) => id !== "new")).toEqual(["c", "a", "b"]);
    expect(ids(deck)).toContain("new");
  });

  it("doesn't bring back songs already sung while others are left", () => {
    const { deck } = dealDeck({ ...base, songs: songs("a", "b", "c"), deck: ["c"], played: ["a", "b"] });
    expect(ids(deck)).toEqual(["c"]);
  });

  it("deals everything again once all songs are sung, not starting with the last one", () => {
    for (let seed = 0; seed < 50; seed++) {
      const { deck, restarted } = dealDeck({ ...base, songs: songs("a", "b", "c"), played: ["a", "b", "c"], lastSongId: "b" }, seeded(seed));
      expect(restarted).toBe(true);
      expect(ids(deck).sort()).toEqual(["a", "b", "c"]);
      expect(deck[0].id).not.toBe("b");
    }
  });

  it("brings a single song back", () => {
    const { deck } = dealDeck({ ...base, songs: songs("a"), played: ["a"], current: "a", lastSongId: "a" });
    expect(ids(deck)).toEqual(["a"]);
  });

  it("is empty without songs", () => {
    expect(dealDeck({ ...base, songs: [] }).deck).toEqual([]);
  });
});

describe("team battle", () => {
  beforeEach(() => {
    localStorage.clear();
    scores.blue = 0;
    scores.red = 0;
    useTeams.setState({
      game: null,
      players: { blue: [], red: [] },
      points: { blue: 0, red: 0 },
      queue: { blue: [], red: [] },
      last: { blue: null, red: null },
      lastSongId: null,
      sung: { blue: [], red: [] },
      songsPlayed: [],
      deck: [],
      deckRestarted: false,
      pool: { kind: "history" },
    });
    useStore.setState({ history: songs("a", "b", "c", "d", "e") });
    const t = useTeams.getState();
    for (const n of ["Ann", "Bob"]) t.addPlayer("blue", n);
    for (const n of ["Cat", "Dan"]) t.addPlayer("red", n);
  });

  /** Launch and sing a round to the end; returns it. */
  const round = (blue: number, red: number) => {
    useTeams.getState().launchRound();
    scores.blue = blue;
    scores.red = red;
    useTeams.getState().finishRound();
    return useTeams.getState().game!;
  };

  it("plays the song the lookahead was told about", () => {
    for (let i = 0; i < 8; i++) {
      const promised = useTeams.getState().upcoming();
      useTeams.getState().launchRound();
      expect(useTeams.getState().game?.song.id).toBe(promised?.id);
      useTeams.getState().finishRound();
    }
  });

  it("knows the next song while a round is on, and it is a different one", () => {
    useTeams.getState().launchRound();
    const now = useTeams.getState().game!.song.id;
    expect(useTeams.getState().upcoming()?.id).not.toBe(now);
  });

  it("sings every song once before any comes back", () => {
    const first = Array.from({ length: 5 }, () => round(50, 40).song.id);
    expect([...first].sort()).toEqual(["a", "b", "c", "d", "e"]);
    const sixth = round(50, 40).song.id;
    expect(sixth).not.toBe(first[4]);
  });

  it("gives everyone a turn, then All Along, scoring 1 then 3 points", () => {
    const r1 = round(80, 60);
    const r2 = round(70, 60);
    expect(r1.kind).toBe("duel");
    expect(new Set([r1.blue, r2.blue])).toEqual(new Set(["Ann", "Bob"]));
    expect(new Set([r1.red, r2.red])).toEqual(new Set(["Cat", "Dan"]));
    expect(useTeams.getState().points).toEqual({ blue: 2, red: 0 });

    const all = round(40, 90);
    expect(all.kind).toBe("all");
    expect(all.members).toEqual({ blue: ["Ann", "Bob"], red: ["Cat", "Dan"] });
    expect(useTeams.getState().points).toEqual({ blue: 2, red: 3 });

    expect(round(50, 50).kind).toBe("duel"); // a fresh cycle
  });

  it("calls equal scores a tie", () => {
    expect(round(61.2, 60.8).result?.winner).toBe("tie");
    expect(useTeams.getState().points).toEqual({ blue: 0, red: 0 });
  });

  it("plays a playlist top to bottom, unless shuffled", () => {
    const ready = (id: string) => ({ key: id, title: id, artist: null, duration: 200, recording: null, status: "ready" as const, meta: song(`p${id}`) });
    const checking = (id: string) => ({ key: id, title: id, artist: null, duration: 200, recording: null, status: "checking" as const });
    const pool = { kind: "playlist" as const, source: "youtube" as const, id: "PLtest", title: "Party", owner: "", thumbnail: null };
    useTeams.getState().setPool({ ...pool, songs: [ready("1"), checking("2"), ready("3"), ready("4")] });
    expect(round(50, 40).song.id).toBe("p1");
    // Track 2 is checked meanwhile: it comes at its place, before 3.
    useTeams.getState().updatePoolSong("2", { status: "ready", meta: song("p2") });
    expect(round(50, 40).song.id).toBe("p2");
    useTeams.getState().setShuffle(true);
    expect(useTeams.getState().pool).toMatchObject({ shuffle: true });
    const rest = new Set([round(50, 40).song.id, round(50, 40).song.id]);
    expect(rest).toEqual(new Set(["p3", "p4"]));
  });

  it("puts a song whose round was left back at its place in the playlist", () => {
    // 1 was left before the end (not played), 2 was sung: 1 comes back first.
    const { deck } = dealDeck({ songs: songs("1", "2", "3"), deck: ["3"], played: ["2"], lastSongId: "1", ordered: true });
    expect(deck.map((m) => m.id)).toEqual(["1", "3"]);
  });

  it("plays a playlist's ready songs only, once a playlist is picked", () => {
    const ready = (id: string) => ({ key: id, title: id, artist: null, duration: 200, recording: null, status: "ready" as const, meta: song(`p${id}`) });
    useTeams.getState().setPool({
      kind: "playlist",
      source: "youtube",
      id: "PLtest",
      title: "Party",
      owner: "me",
      thumbnail: null,
      songs: [ready("1"), ready("2"), { key: "3", title: "3", artist: null, duration: 200, recording: null, status: "checking" }],
    });
    const played = new Set([round(50, 40).song.id, round(50, 40).song.id]);
    expect(played).toEqual(new Set(["p1", "p2"]));
    // A track checked meanwhile joins the play order.
    useTeams.getState().updatePoolSong("3", { status: "ready", meta: song("p3") });
    expect(useTeams.getState().upcoming()?.id).toBe("p3");
  });

  it("says why a playlist battle can't start yet", () => {
    useStore.setState({ history: [] });
    const toast = vi.fn();
    useStore.setState({ toast });
    useTeams.getState().setPool({ kind: "playlist", source: "youtube", id: "PLtest", title: "Party", owner: "", thumbnail: null, songs: [{ key: "1", title: "1", artist: null, duration: 200, recording: null, status: "checking" }] });
    useTeams.getState().launchRound();
    expect(useTeams.getState().game).toBeNull();
    expect(toast.mock.calls[0][0]).toMatch(/still being checked/);
  });

  it("keeps the play order across restarts (it is saved)", () => {
    round(50, 40);
    const saved = JSON.parse(localStorage.getItem("openkaraoke.teams.v1")!);
    expect(saved.deck).toEqual(useTeams.getState().deck);
    expect(saved.deck).toHaveLength(4);
  });
});
