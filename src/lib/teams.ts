/**
 * Team karaoke: a blue and a red team. Each round draws one singer per team
 * (blue sings on the blue SingStar mic, red on the red one) on a random song
 * from the battle's song list: "Sung recently", or a playlist (see
 * playlists.ts and battleSongs.ts). Singers come from a shuffled queue per team, so
 * everyone sings once before anyone sings twice. The best score wins the
 * round and a point for their team.
 *
 * Once every player of both teams has had a turn, the next round is "All
 * Along": each whole team sings together on its mic, for 3 points. Then a new
 * cycle starts with a fresh order. A battle never opens with All Along.
 *
 * Songs come from a shuffled play order (the deck), dealt once and kept, so
 * the next round's song is known in advance: it is downloaded and separated
 * while the current round is sung (`startLookahead`), and starts at once.
 */
import { create } from "zustand";
import { api, onSeparateDone, onStemsError, onStemsReady, type AudioStatus, type SongMeta } from "./api";
import { lyricsKnown, openSong } from "./loader";
import { playerScore } from "./melody";
import { poolSongs, type PoolSong, type SongPool } from "./playlists";
import { prepareAhead, prepareFailed } from "./prepare";
import { useStore } from "./store";

export type Team = "blue" | "red";
export const TEAMS: Team[] = ["blue", "red"];

export interface RoundResult {
  blue: number | null;
  red: number | null;
  winner: Team | "tie";
}

export type RoundKind = "duel" | "all";

/** Points for winning a round. */
export const ROUND_POINTS: Record<RoundKind, number> = { duel: 1, all: 3 };

export interface Game {
  kind: RoundKind;
  /** The singer of each team; in an All Along round, the team's name. */
  blue: string;
  red: string;
  /** Who is singing on each mic (one name in a duel, the whole team in All Along). */
  members: Record<Team, string[]>;
  song: SongMeta;
  result: RoundResult | null;
}

interface Saved {
  players: Record<Team, string[]>;
  points: Record<Team, number>;
  /** Who is still to sing in the current round of each team. */
  queue: Record<Team, string[]>;
  last: Record<Team, string | null>;
  lastSongId: string | null;
  /** Who has had a solo turn since the last All Along round. */
  sung: Record<Team, string[]>;
  /** Songs already sung in this competition (cleared by Reset points). */
  songsPlayed: string[];
  /** Upcoming songs in play order (song ids from "Sung recently"). */
  deck: string[];
  /** The deck was dealt again after every song had been sung: say so at the next round. */
  deckRestarted: boolean;
  /** Where the songs come from. */
  pool: SongPool;
}

/**
 * Why the team mics (Audio setup → Team battle) can't give each team its own
 * voice and score; null when they can.
 */
export function teamMicProblem(audio: AudioStatus | null): string | null {
  const [blue, red] = audio?.players ?? [];
  if (!blue || !red) return null;
  if (blue.error || red.error) {
    const why = [blue.error && `blue team mic: ${blue.error}`, red.error && `red team mic: ${red.error}`].filter(Boolean).join("; ");
    return `No separate mic for each team (${why}). Pick one for each team in Audio setup.`;
  }
  if (blue.device === red.device && (blue.channel === red.channel || blue.channel < 0 || red.channel < 0)) {
    return "Both teams are on the same mic, so they will get the same score. Pick a mic for each team in Audio setup.";
  }
  return null;
}

/** Everyone in both teams has had a turn since the last All Along. */
export function cycleComplete(s: Pick<Saved, "players" | "sung">): boolean {
  return TEAMS.every((t) => s.players[t].length > 0 && s.players[t].every((p) => s.sung[t].includes(p)));
}

/**
 * The next round is All Along: the cycle is complete and a battle is under
 * way. A battle (launched from the menu) always opens with a duel; a pending
 * All Along then comes right after it.
 */
export function allAlongDue(s: Pick<Saved, "players" | "sung"> & { game: Game | null }): boolean {
  return s.game !== null && cycleComplete(s);
}

interface TeamsStore extends Saved {
  game: Game | null;
  addPlayer: (team: Team, name: string) => boolean;
  removePlayer: (team: Team, name: string) => void;
  resetPoints: () => void;
  /** Use these songs from now on (a new play order is dealt). */
  setPool: (pool: SongPool) => void;
  /** Play the playlist in random order (else top to bottom); a new order is dealt. */
  setShuffle: (on: boolean) => void;
  /** A playlist track was checked. */
  updatePoolSong: (key: string, patch: Partial<PoolSong>) => void;
  /** The songs rounds can use now. */
  songs: () => SongMeta[];
  /** The song the next round will use (dealing the deck if needed). */
  upcoming: () => SongMeta | null;
  launchRound: () => void;
  finishRound: () => void;
  endGame: () => void;
}

const KEY = "openkaraoke.teams.v1";
const EMPTY: Saved = {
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
};

function load(): Saved {
  try {
    const raw = localStorage.getItem(KEY);
    return raw ? { ...EMPTY, ...(JSON.parse(raw) as Partial<Saved>) } : EMPTY;
  } catch {
    return EMPTY;
  }
}

/** A random number in [0, 1); tests pass a seeded one. */
export type Rng = () => number;

export function shuffle<T>(xs: T[], rng: Rng = Math.random): T[] {
  const a = [...xs];
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(rng() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
}

export interface DealInput {
  /** Songs a round can use, in "Sung recently" order. */
  songs: SongMeta[];
  /** The saved play order (song ids). */
  deck: string[];
  /** Songs sung to the end in this competition. */
  played: string[];
  /** The song of the round on now, if any: never dealt. */
  current?: string | null;
  /** The last song a round used: not first in a fresh deal. */
  lastSongId: string | null;
  /** Keep `songs`' order (a playlist played top to bottom) instead of shuffling. */
  ordered?: boolean;
}

/**
 * The play order, kept up to date: songs that can't be sung any more drop
 * out, songs added to "Sung recently" since it was dealt join at a random
 * place, and once it runs out every song is dealt again (avoiding the one
 * just sung first). `restarted`: it was dealt again after songs had been
 * played, so the competition's played list starts over.
 *
 * `ordered`: the same, in the songs' own order. Songs checked late, or
 * whose round was left before the end, come at their place in the list.
 */
export function dealDeck({ songs, deck: saved, played: playedIds, current, lastSongId, ordered = false }: DealInput, rng: Rng = Math.random): { deck: SongMeta[]; restarted: boolean } {
  const byId = new Map(songs.map((m) => [m.id, m]));
  const played = new Set(playedIds);
  const deck = saved.map((id) => byId.get(id)).filter((m): m is SongMeta => !!m && m.id !== current);
  const known = new Set(deck.map((m) => m.id));
  for (const m of songs) {
    if (known.has(m.id) || played.has(m.id) || m.id === current) continue;
    deck.splice(ordered ? deck.length : Math.floor(rng() * (deck.length + 1)), 0, m);
    known.add(m.id);
  }
  if (ordered) {
    const place = new Map(songs.map((m, i) => [m.id, i]));
    deck.sort((a, b) => place.get(a.id)! - place.get(b.id)!);
  }
  let restarted = false;
  if (!deck.length && songs.length) {
    deck.push(...(ordered ? songs.filter((m) => m.id !== current) : shuffle(songs.filter((m) => m.id !== current), rng)));
    if (!deck.length) deck.push(...songs); // a single song: it comes back
    if (deck.length > 1 && deck[0].id === lastSongId) [deck[0], deck[1]] = [deck[1], deck[0]];
    restarted = played.size > 0;
  }
  return { deck, restarted };
}

export const useTeams = create<TeamsStore>((set, get) => {
  const save = (patch: Partial<Saved>) => {
    set(patch);
    const { players, points, queue, last, lastSongId, sung, songsPlayed, deck, deckRestarted, pool } = get();
    try {
      localStorage.setItem(KEY, JSON.stringify({ players, points, queue, last, lastSongId, sung, songsPlayed, deck, deckRestarted, pool }));
    } catch {
      /* storage unavailable */
    }
  };

  /** Next singer of a team: a fresh permutation once everyone has sung. */
  const draw = (team: Team, queue: Record<Team, string[]>): string => {
    const { players, last } = get();
    let q = queue[team].filter((n) => players[team].includes(n));
    if (!q.length) {
      q = shuffle(players[team]);
      // Don't start the new round with whoever closed the last one.
      if (q.length > 1 && q[0] === last[team]) [q[0], q[1]] = [q[1], q[0]];
    }
    const name = q.shift()!;
    queue[team] = q;
    return name;
  };

  /** Songs a round can use: from the song list, with lyrics, and preparable. */
  const singable = () => poolSongs(get().pool, useStore.getState().history, lyricsKnown).filter((m) => !prepareFailed(m.id));

  /** The play order (see `dealDeck`), saved when it changes. */
  const deal = (): SongMeta[] => {
    const { deck: saved, songsPlayed, lastSongId, game } = get();
    const { pool } = get();
    const ordered = pool.kind === "playlist" && !pool.shuffle;
    const { deck, restarted } = dealDeck({ songs: singable(), deck: saved, played: songsPlayed, current: game?.song.id, lastSongId, ordered });
    const ids = deck.map((m) => m.id);
    if (restarted) save({ deck: ids, songsPlayed: [], deckRestarted: true });
    else if (ids.join() !== saved.join()) save({ deck: ids });
    return deck;
  };

  return {
    ...load(),
    game: null,

    upcoming: () => deal()[0] ?? null,

    songs: singable,

    setPool: (pool) => save({ pool, deck: [] }),

    setShuffle: (on) => {
      const { pool } = get();
      if (pool.kind === "playlist") save({ pool: { ...pool, shuffle: on }, deck: [] });
    },

    updatePoolSong: (key, patch) => {
      const { pool } = get();
      if (pool.kind !== "playlist") return;
      save({ pool: { ...pool, songs: pool.songs.map((s) => (s.key === key ? { ...s, ...patch } : s)) } });
    },

    addPlayer: (team, raw) => {
      const name = raw.trim().slice(0, 32);
      const { players } = get();
      if (!name || [...players.blue, ...players.red].some((n) => n.toLowerCase() === name.toLowerCase())) return false;
      save({ players: { ...players, [team]: [...players[team], name] } });
      return true;
    },

    removePlayer: (team, name) => {
      const { players, queue, sung } = get();
      save({
        players: { ...players, [team]: players[team].filter((n) => n !== name) },
        queue: { ...queue, [team]: queue[team].filter((n) => n !== name) },
        sung: { ...sung, [team]: sung[team].filter((n) => n !== name) },
      });
    },

    // A fresh game: no points, a new shuffled order, nobody has had a turn yet.
    resetPoints: () =>
      save({
        points: { blue: 0, red: 0 },
        queue: { blue: [], red: [] },
        sung: { blue: [], red: [] },
        last: { blue: null, red: null },
        songsPlayed: [],
        deck: [],
        deckRestarted: false,
      }),

    launchRound: () => {
      const app = useStore.getState();
      const { players } = get();
      if (!players.blue.length || !players.red.length) {
        app.toast("Add at least one player to each team first.", "error");
        return;
      }
      const { pool } = get();
      if (pool.kind === "history" && !app.history.length) {
        app.toast("Sing a song first: rounds pick from “Sung recently”.", "error");
        return;
      }
      // The next song in play order (only songs with lyrics can be sung).
      const song = deal()[0];
      if (!song) {
        const checking = pool.kind === "playlist" && pool.songs.some((s) => s.status === "checking");
        app.toast(
          pool.kind === "history"
            ? "None of the songs in “Sung recently” has lyrics yet."
            : checking
              ? "No song of the playlist is ready yet: they are still being checked."
              : "None of the playlist's songs could be found with lyrics. Pick another playlist.",
          "error"
        );
        return;
      }
      save({ deck: get().deck.filter((id) => id !== song.id) });
      if (get().deckRestarted) {
        save({ deckRestarted: false });
        app.toast("Every recent song has been sung in this competition: songs can come up again.", "info");
      }
      let game: Game;
      if (allAlongDue(get())) {
        // Everyone has had a turn: the whole teams sing together.
        game = { kind: "all", blue: "Blue team", red: "Red team", members: { blue: [...players.blue], red: [...players.red] }, song, result: null };
        save({ lastSongId: song.id });
      } else {
        const queue = { blue: [...get().queue.blue], red: [...get().queue.red] };
        const blue = draw("blue", queue);
        const red = draw("red", queue);
        const { sung } = get();
        const add = (t: Team, n: string) => (sung[t].includes(n) ? sung[t] : [...sung[t], n]);
        save({ queue, last: { blue, red }, lastSongId: song.id, sung: { blue: add("blue", blue), red: add("red", red) } });
        game = { kind: "duel", blue, red, members: { blue: [blue], red: [red] }, song, result: null };
      }
      // Leave the previous score card first, or it would score this new round at once.
      useStore.setState({ ended: false });
      set({ game });
      const problem = teamMicProblem(app.audio);
      if (problem) app.toast(problem, "error");
      // Each mic gets its own voice and score.
      app.setParam("duet", 1);
      void openSong(song);
    },

    finishRound: () => {
      const { game, points } = get();
      if (!game || game.result) return;
      const blue = playerScore(0);
      const red = playerScore(1);
      const b = blue ?? 0;
      const r = red ?? 0;
      const winner: RoundResult["winner"] = Math.round(b) === Math.round(r) ? "tie" : b > r ? "blue" : "red";
      set({ game: { ...game, result: { blue, red, winner } } });
      // Sung to the end: this song is used up for the competition.
      const { songsPlayed } = get();
      const patch: Partial<Saved> = { songsPlayed: songsPlayed.includes(game.song.id) ? songsPlayed : [...songsPlayed, game.song.id] };
      if (winner !== "tie") patch.points = { ...points, [winner]: points[winner] + ROUND_POINTS[game.kind] };
      // All Along closes the cycle: a fresh order of solo turns starts.
      if (game.kind === "all") {
        patch.sung = { blue: [], red: [] };
        patch.queue = { blue: [], red: [] };
      }
      save(patch);
    },

    endGame: () => {
      if (!get().game) return;
      set({ game: null });
      useStore.getState().setParam("duet", 0);
    },
  };
});

// Leaving the stage ends the duel (back to one singer).
useStore.subscribe((s, prev) => {
  if (prev.view === "stage" && s.view !== "stage") useTeams.getState().endGame();
});

// ------------------------------------------------------------------ lookahead

let ahead = false;

/**
 * Prepare the next round's song while this one is sung (one song ahead).
 * A song that can't be prepared drops out of the play order and the one
 * after it is tried.
 */
async function prepareNext() {
  const { game } = useTeams.getState();
  if (!game || ahead) return;
  ahead = true;
  try {
    for (let tries = 0; tries < 3; tries++) {
      const next = useTeams.getState().upcoming();
      if (!next || next.id === game.song.id) return;
      if ((await prepareAhead(next)) !== "failed") return;
    }
  } finally {
    ahead = false;
  }
}

/** Keep the next round's song prepared during a battle. Call once at startup; returns cleanup. */
export function startLookahead() {
  const unsubscribe = useTeams.subscribe((s, prev) => {
    if (s.game === prev.game) return;
    if (s.game) void prepareNext();
    // Battle over: a song still being prepared becomes ordinary background work.
    else void api.lookaheadEnd().catch(() => {});
  });
  // The current song finished separating (the model is free), or a job ended.
  const listeners = [onSeparateDone(() => void prepareNext()), onStemsReady(() => void prepareNext()), onStemsError(() => void prepareNext())];
  // Retry while busy (e.g. a song still separating that we don't hear about).
  const timer = setInterval(() => void prepareNext(), 15_000);
  return () => {
    unsubscribe();
    clearInterval(timer);
    for (const un of listeners) void un.then((f) => f());
  };
}
