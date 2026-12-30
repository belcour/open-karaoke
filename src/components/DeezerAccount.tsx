import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useState } from "react";
import { api, errorText, type SecretsInfo } from "../lib/api";

/**
 * Deezer sign-in, for private playlists: the `arl` cookie of a deezer.com
 * session (Deezer gives apps no other way in). Public playlists work without.
 */
export function DeezerAccount({ onSignedIn }: { onSignedIn?: () => void }) {
  const [account, setAccount] = useState<string | null | undefined>(undefined);
  const [arl, setArl] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [vault, setVault] = useState<SecretsInfo | null>(null);
  const [howTo, setHowTo] = useState(false);

  useEffect(() => {
    api.deezerAccount().then(setAccount).catch(() => setAccount(null));
    api.secretsInfo().then(setVault).catch(() => setVault(null));
  }, []);

  const signIn = async () => {
    setBusy(true);
    setError(null);
    try {
      const { user } = await api.deezerSignIn(arl);
      setAccount(user);
      setArl("");
      onSignedIn?.();
    } catch (e) {
      setError(errorText(e));
    }
    setBusy(false);
  };

  if (account === undefined) return null;
  return (
    <>
      <label>Deezer account</label>
      {account ? (
        <div className="usdb-row">
          <span>
            Signed in as <b>{account}</b>
          </span>
          <button
            className="btn small"
            onClick={async () => {
              await api.deezerSignOut().catch(() => {});
              setAccount(null);
            }}
          >
            Sign out
          </button>
        </div>
      ) : (
        <form
          className="usdb-row"
          onSubmit={(e) => {
            e.preventDefault();
            void signIn();
          }}
        >
          <input placeholder="arl cookie" type="password" value={arl} onChange={(e) => setArl(e.target.value)} autoComplete="off" spellCheck={false} />
          <button className="btn small primary" type="submit" disabled={busy || !arl.trim()}>
            {busy ? "Signing in…" : "Sign in"}
          </button>
        </form>
      )}
      {error && <p className="help err">{error}</p>}
      <p className="help">
        Public playlists work without signing in. For your own and private ones, Deezer has no sign-in for apps, so the app uses your
        browser's: the <b>arl</b> cookie of{" "}
        <button className="link" onClick={() => void openUrl("https://www.deezer.com")}>
          deezer.com
        </button>{" "}
        once you're signed in there.{" "}
        {!account && (
          <button className="link" onClick={() => setHowTo(!howTo)}>
            {howTo ? "Hide how" : "How to copy it"}
          </button>
        )}
      </p>
      {howTo && !account && (
        <ol className="help how-to">
          <li>Sign in on deezer.com in your browser.</li>
          <li>
            Press <span className="kbd">F12</span> to open the developer tools, then go to <b>Storage</b> (Firefox) or <b>Application</b> (Chrome,
            Edge) → <b>Cookies</b> → <b>https://www.deezer.com</b>.
          </li>
          <li>
            Copy the <b>Value</b> of the cookie named <b>arl</b> (a long string of letters and digits), and paste it above.
          </li>
        </ol>
      )}
      <p className="help">
        The cookie works like a password for your Deezer account: don't share it. It stays on this computer and is only sent to deezer.com
        {vault && (vault.keychain ? `, kept in ${vault.name}.` : ", in a file in the app's data folder that only your account can read.")} It
        lasts a few months; when it expires, the app asks for it again.
      </p>
    </>
  );
}
