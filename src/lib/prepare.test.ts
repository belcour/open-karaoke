import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SongMeta } from "./api";

/**
 * The battle lookahead against a fake Rust side: which commands it sends,
 * and how it reads the answers. Each test gets fresh module state (the
 * failed list, the job in flight).
 */
type Answer = (args: Record<string, unknown>) => unknown;
let backend: Record<string, Answer>;
let calls: { cmd: string; args: Record<string, unknown> }[];

const song = { id: "song-1", title: "Song", artist: "Artist" } as SongMeta;

async function load() {
  vi.resetModules();
  const prepare = await import("./prepare");
  const library = await import("./library");
  return { ...prepare, ...library };
}

beforeEach(() => {
  localStorage.clear();
  calls = [];
  backend = {
    stems_cached: () => [],
    yt_download: ({ id }) => `C:/cache/${id}.m4a`,
    yt_search: () => [],
    usdb_account: () => null,
    stems_prepare: () => true,
  };
  mockIPC((cmd, args) => {
    calls.push({ cmd, args: (args ?? {}) as Record<string, unknown> });
    const answer = backend[cmd];
    if (!answer) throw `unexpected command ${cmd}`;
    return answer((args ?? {}) as Record<string, unknown>);
  });
});

afterEach(() => clearMocks());

describe("prepareAhead", () => {
  it("is ready at once when the song is already separated", async () => {
    const p = await load();
    p.saveToLibrary(song.id, { sourceId: "yt1", sourcePath: "C:/cache/yt1.m4a" });
    backend.stems_cached = ({ ids }) => ids;
    expect(await p.prepareAhead(song)).toBe("ready");
    expect(calls.map((c) => c.cmd)).not.toContain("stems_prepare");
  });

  it("starts a lookahead separation of the known recording", async () => {
    const p = await load();
    p.saveToLibrary(song.id, { sourceId: "yt1", sourcePath: "C:/cache/yt1.m4a" });
    expect(await p.prepareAhead(song)).toBe("started");
    const job = calls.find((c) => c.cmd === "stems_prepare");
    expect(job?.args).toEqual({ path: "C:/cache/yt1.m4a", id: "yt1", lookahead: true });
  });

  it("doesn't start the same song twice", async () => {
    const p = await load();
    p.saveToLibrary(song.id, { sourceId: "yt1", sourcePath: "C:/cache/yt1.m4a" });
    await p.prepareAhead(song);
    expect(await p.prepareAhead(song)).toBe("started");
    expect(calls.filter((c) => c.cmd === "stems_prepare")).toHaveLength(1);
  });

  it("says busy (try later) while another separation runs, without giving up on the song", async () => {
    const p = await load();
    p.saveToLibrary(song.id, { sourceId: "yt1", sourcePath: "C:/cache/yt1.m4a" });
    backend.stems_prepare = () => {
      throw "busy";
    };
    expect(await p.prepareAhead(song)).toBe("busy");
    expect(p.prepareFailed(song.id)).toBe(false);
  });

  it("gives up on a song with no recording found, so the battle skips it", async () => {
    const p = await load();
    expect(await p.prepareAhead(song)).toBe("failed");
    expect(p.prepareFailed(song.id)).toBe(true);
    // And doesn't search again.
    calls = [];
    expect(await p.prepareAhead(song)).toBe("failed");
    expect(calls).toEqual([]);
  });

  it("gives up on a song whose download fails", async () => {
    const p = await load();
    p.saveToLibrary(song.id, { sourceId: "yt1", sourcePath: "C:/old/yt1.m4a" });
    backend.yt_download = () => {
      throw "Video unavailable";
    };
    expect(await p.prepareAhead(song)).toBe("failed");
  });

  it("is ready when the backend finds it cached after all", async () => {
    const p = await load();
    p.saveToLibrary(song.id, { sourceId: "yt1", sourcePath: "C:/cache/yt1.m4a" });
    backend.stems_prepare = () => false;
    expect(await p.prepareAhead(song)).toBe("ready");
  });
});
