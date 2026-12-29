import { useEffect, useState } from "react";
import { api, errorText, type YtBrowser, type YtPlaylistInfo } from "../lib/api";
import { Select } from "./Controls";

const mac = /Mac/i.test(navigator.userAgent);
const windows = /Windows/i.test(navigator.userAgent);
/** Chromium browsers on Windows encrypt their cookies for themselves only. */
const locked = (b: YtBrowser) => windows && b !== "firefox";

const BROWSERS: { value: YtBrowser; name: string }[] = [
  { value: "firefox", name: "Firefox" },
  { value: "chrome", name: "Chrome" },
  { value: "edge", name: "Edge" },
  { value: "brave", name: "Brave" },
  ...(mac ? [{ value: "safari" as const, name: "Safari" }] : []),
];

/**
 * The browser whose YouTube sign-in opens the user's private playlists. A
 * choice is tried (the user's playlists are listed) before it is kept.
 */
export function YoutubeAccount({ onPlaylists }: { onPlaylists?: (list: YtPlaylistInfo[]) => void }) {
  const [browser, setBrowser] = useState<YtBrowser | null | undefined>(undefined);
  const [busy, setBusy] = useState<YtBrowser | null>(null);
  const [note, setNote] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    api.ytAccount().then(setBrowser).catch(() => setBrowser(null));
  }, []);

  const choose = async (b: YtBrowser | "") => {
    setNote(null);
    if (!b) {
      await api.ytSetAccount(null).catch(() => {});
      setBrowser(null);
      return;
    }
    setBusy(b);
    try {
      const list = await api.ytMyPlaylists(b);
      await api.ytSetAccount(b);
      setBrowser(b);
      setNote({ ok: true, text: `Signed in through ${BROWSERS.find((x) => x.value === b)?.name}: ${list.length} ${list.length === 1 ? "playlist" : "playlists"} found.` });
      onPlaylists?.(list);
    } catch (e) {
      setNote({ ok: false, text: errorText(e) });
    }
    setBusy(null);
  };

  if (browser === undefined) return null;
  const options = [
    { label: "Not signed in (public and unlisted playlists only)", value: "" },
    ...BROWSERS.map((b) => ({ label: `The ${b.name} sign-in${locked(b.value) ? " (often blocked on Windows)" : ""}`, value: b.value })),
  ];
  return (
    <>
      <label>YouTube account</label>
      <Select value={busy ?? browser ?? ""} options={options} onChange={(v) => void choose(v as YtBrowser | "")} />
      {busy && (
        <p className="help">
          <span className="spinner inline" /> Looking for your playlists…
        </p>
      )}
      {note && <p className={`help ${note.ok ? "" : "err"}`}>{note.text}</p>}
      <p className="help">
        Opens your private playlists, Liked videos and Watch later with the YouTube account you're signed in to in that browser. The app reads the
        sign-in only when it opens a playlist and doesn't keep it; songs are still downloaded signed out.
        {windows && " On Windows, Chrome, Edge and Brave lock their sign-in away from other apps: use Firefox."}
      </p>
    </>
  );
}
