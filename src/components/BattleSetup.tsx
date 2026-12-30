import { useEffect, useMemo, useRef, useState } from "react";
import { errorText } from "../lib/api";
import { chooseHistory, choosePlaylist, retryFailed } from "../lib/battleSongs";
import { lyricsKnown } from "../lib/loader";
import { poolSongs, SOURCES, sourceById, type PlaylistInfo, type PoolSong, type SourceId, type TrackStatus } from "../lib/playlists";
import { useStore } from "../lib/store";
import { useTeams } from "../lib/teams";
import { Toggle } from "./Controls";
import { Check } from "./Icons";
import { DeezerAccount } from "./DeezerAccount";
import { YoutubeAccount } from "./YoutubeAccount";

/** "Sung recently", or one of the playlist sources. */
type Tab = "history" | SourceId;

const STATUS: Record<TrackStatus, string> = {
  checking: "Checking…",
  ready: "Ready",
  "no-lyrics": "No lyrics found",
  "not-found": "Song not found",
  error: "Couldn't check",
};

/** Before a team battle: where its songs come from. */
export function BattleSetup() {
  const open = useStore((s) => s.battleSetupOpen);
  if (!open) return null;
  return <BattleSetupDialog />;
}

function BattleSetupDialog() {
  const set = useStore((s) => s.set);
  const history = useStore((s) => s.history);
  const pool = useTeams((s) => s.pool);
  const teamsReady = useTeams((s) => s.players.blue.length > 0 && s.players.red.length > 0);
  const launchRound = useTeams((s) => s.launchRound);
  const [tab, setTab] = useState<Tab>(pool.kind === "playlist" ? pool.source : "history");
  const close = () => set({ battleSetupOpen: false });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const recent = useMemo(() => poolSongs({ kind: "history" }, history, lyricsKnown), [history]);
  const ready = useMemo(() => poolSongs(pool, history, lyricsKnown), [pool, history]);

  const start = () => {
    close();
    launchRound();
  };

  return (
    <div className="modal-bg" onMouseDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal battle-setup">
        <h3>Launch team karaoke</h3>
        <div className="sub">Pick the songs for the rounds: the ones you've sung (in random order), or a playlist (in its order, or shuffled).</div>

        <div className="seg source-tabs">
          <button className={tab === "history" ? "on" : ""} onClick={() => setTab("history")}>
            Sung recently
          </button>
          {SOURCES.map((s) => (
            <button key={s.id} className={tab === s.id ? "on" : ""} onClick={() => setTab(s.id)}>
              {s.name}
              {!s.ready && <small> soon</small>}
            </button>
          ))}
        </div>

        {tab === "history" ? (
          <div className="pool-choice">
            <p className="help">
              {recent.length
                ? `${recent.length} ${recent.length === 1 ? "song" : "songs"} with lyrics in “Sung recently”.`
                : "No song in “Sung recently” yet: sing one first, or pick a playlist."}
            </p>
            {pool.kind === "history" ? (
              <div className="pool-current">
                <Check /> The rounds use “Sung recently”.
              </div>
            ) : (
              <button className="btn" disabled={!recent.length} onClick={chooseHistory}>
                Use “Sung recently”
              </button>
            )}
          </div>
        ) : (
          <PlaylistPicker source={tab} />
        )}

        {pool.kind === "playlist" && <PoolStatus songs={pool.songs} title={pool.title} owner={pool.owner} thumbnail={pool.thumbnail} />}

        <div className="row battle-actions">
          <span className="help">
            {!teamsReady
              ? "Add players to both teams first (Teams page)."
              : ready.length
                ? `${ready.length} ${ready.length === 1 ? "song" : "songs"} ready.`
                : pool.kind === "playlist"
                  ? "Waiting for a first song to be checked…"
                  : ""}
          </span>
          <button className="btn" onClick={close}>
            Cancel
          </button>
          <button className="btn primary" disabled={!teamsReady || !ready.length} onClick={start}>
            Start
          </button>
        </div>
      </div>
    </div>
  );
}

/** Search a source's playlists, or open a pasted link. */
function PlaylistPicker({ source: id }: { source: SourceId }) {
  const source = sourceById(id);
  const toast = useStore((s) => s.toast);
  const pool = useTeams((s) => s.pool);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<PlaylistInfo[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** No YouTube account yet (or it stopped working): show the picker. */
  const [needAccount, setNeedAccount] = useState(false);
  /** The results are the user's own playlists. */
  const [mineShown, setMineShown] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const link = source.parseLink(query);

  useEffect(() => {
    setResults(null);
    setError(null);
    setNeedAccount(false);
    setMineShown(false);
    input.current?.focus();
  }, [id]);

  const use = async (playlistId: string) => {
    setBusy(playlistId);
    setError(null);
    try {
      await choosePlaylist(id, playlistId);
    } catch (e) {
      setError(errorText(e));
    }
    setBusy(null);
  };

  const showMine = (list: PlaylistInfo[]) => {
    setResults(list);
    setMineShown(true);
    setNeedAccount(false);
  };
  const mine = async () => {
    if (!source.mine) return;
    setBusy("mine");
    setError(null);
    try {
      if (source.signedIn && !(await source.signedIn())) setNeedAccount(true);
      else showMine(await source.mine());
    } catch (e) {
      setError(errorText(e));
      setNeedAccount(true); // maybe signed out since: let them pick again
    }
    setBusy(null);
  };

  const search = async () => {
    setMineShown(false);
    if (link) return use(link);
    if (!query.trim()) return;
    setBusy("search");
    setError(null);
    try {
      setResults(await source.search(query.trim()));
    } catch (e) {
      setResults(null);
      setError(errorText(e));
    }
    setBusy(null);
  };

  if (!source.ready) {
    return <p className="help pool-choice">{source.name} playlists are coming soon. For now, pick a YouTube or Deezer playlist, or “Sung recently”.</p>;
  }
  const inUse = (p: PlaylistInfo) => pool.kind === "playlist" && pool.source === p.source && pool.id === p.id;

  return (
    <div className="pool-choice">
      <form
        className="row playlist-search"
        onSubmit={(e) => {
          e.preventDefault();
          void search().catch((err) => toast(errorText(err), "error"));
        }}
      >
        <input ref={input} value={query} placeholder={source.placeholder} onChange={(e) => setQuery(e.target.value)} spellCheck={false} />
        <button className="btn small primary" type="submit" disabled={!!busy || !query.trim()}>
          {busy === "search" ? "Searching…" : link ? "Open" : "Search"}
        </button>
        {source.mine && (
          <button className="btn small" type="button" disabled={!!busy} onClick={() => void mine()}>
            {busy === "mine" ? "Loading…" : "My playlists"}
          </button>
        )}
      </form>
      {error && <p className="help err">{error}</p>}
      {needAccount && (
        <div className="pool-account">
          {id === "youtube" ? (
            <YoutubeAccount
              onPlaylists={(list) => {
                setError(null);
                showMine(list.map((p) => ({ source: "youtube" as const, ...p })));
              }}
            />
          ) : id === "deezer" ? (
            <DeezerAccount
              onSignedIn={() => {
                setError(null);
                void mine();
              }}
            />
          ) : null}
        </div>
      )}
      {mineShown && results && <p className="help">Your playlists, private ones included:</p>}
      {busy && busy !== "search" && busy !== "mine" && (
        <p className="help">
          <span className="spinner inline" /> Opening the playlist…
        </p>
      )}
      {results && !results.length && <p className="help">No playlists found.</p>}
      {results && results.length > 0 && (
        <ul className="playlist-results">
          {results.map((p) => (
            <li key={p.id}>
              {p.thumbnail ? <img src={p.thumbnail} alt="" loading="lazy" /> : <span className="thumb" />}
              <div>
                <b>{p.title}</b>
                <span>
                  {p.owner}
                  {p.count !== null && ` · ${p.count} videos`}
                </span>
              </div>
              {inUse(p) ? (
                <span className="pool-current small">
                  <Check /> In use
                </span>
              ) : (
                <button className="btn small" disabled={!!busy} onClick={() => void use(p.id)}>
                  {busy === p.id ? "Opening…" : "Use"}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** The playlist in use: how far its check is, and each track's state. */
function PoolStatus({ songs, title, owner, thumbnail }: { songs: PoolSong[]; title: string; owner: string; thumbnail: string | null }) {
  const [showAll, setShowAll] = useState(false);
  const shuffle = useTeams((s) => s.pool.kind === "playlist" && !!s.pool.shuffle);
  const setShuffle = useTeams((s) => s.setShuffle);
  const count = (st: TrackStatus) => songs.filter((s) => s.status === st).length;
  const ready = count("ready");
  const left = count("checking");
  const failed = count("error");
  const skipped = count("no-lyrics") + count("not-found");
  const done = songs.length - left;
  return (
    <div className="pool-status">
      <div className="pool-head">
        {thumbnail ? <img src={thumbnail} alt="" /> : <span className="thumb" />}
        <div>
          <b>{title}</b>
          <span>
            {owner ? `${owner} · ` : ""}
            {songs.length} tracks
          </span>
        </div>
      </div>
      <div className="cycle-bar">
        <i style={{ width: `${songs.length ? (done / songs.length) * 100 : 0}%` }} />
      </div>
      <Toggle
        on={shuffle}
        onChange={setShuffle}
        label="Shuffle"
        hint={shuffle ? "Rounds draw the songs in random order." : "Rounds follow the playlist, from the top."}
      />
      <p className="help">
        {ready} ready
        {left > 0 && ` · checking ${left} more (lyrics and song details; rounds can start meanwhile)`}
        {skipped > 0 && ` · ${skipped} skipped (not found, or no lyrics)`}
        {failed > 0 && (
          <>
            {` · ${failed} couldn't be checked `}
            <button className="link" onClick={retryFailed}>
              Try again
            </button>
          </>
        )}
      </p>
      <button className="link" onClick={() => setShowAll(!showAll)}>
        {showAll ? "Hide the tracks" : "Show the tracks"}
      </button>
      {showAll && (
        <ul className="pool-tracks">
          {songs.map((s) => (
            <li key={s.key} className={s.status}>
              <span title={s.title}>{s.meta ? `${s.meta.artist} – ${s.meta.title}` : s.title}</span>
              <small>{s.status === "checking" ? <span className="spinner inline" /> : STATUS[s.status]}</small>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
