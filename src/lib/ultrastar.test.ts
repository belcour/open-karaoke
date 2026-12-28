import { describe, expect, it } from "vitest";
import type { RefNote } from "./api";
import { alignToMelody, parseUltrastar, toLines, type UsFile } from "./ultrastar";

// BPM 300 in UltraStar means 300 × 4 beats a minute: one beat = 0.05 s.
const song = (body: string[], head = ["#TITLE:Test", "#ARTIST:Someone", "#BPM:300", "#GAP:1000"]) => [...head, ...body, "E"].join("\n");

describe("parseUltrastar", () => {
  it("times syllables from BPM and GAP, with notes from middle C", () => {
    const file = parseUltrastar(song([": 0 4 0 Hel", ": 4 4 2 lo", "- 10", "* 12 8 4  world"]));
    expect(file.lines).toHaveLength(2);
    const [hel, lo] = file.lines[0];
    expect(hel).toMatchObject({ text: "Hel", midi: 60, kind: "normal" });
    expect(hel.start).toBeCloseTo(1);
    expect(hel.end).toBeCloseTo(1.2);
    expect(lo.start).toBeCloseTo(1.2);
    expect(file.lines[1][0]).toMatchObject({ text: " world", midi: 64, kind: "golden" });
  });

  it("reads decimal commas in the header", () => {
    const file = parseUltrastar(song([": 0 4 0 La"], ["#BPM:300,0", "#GAP:500"]));
    expect(file.lines[0][0].start).toBeCloseTo(0.5);
  });

  it("leaves freestyle and rap out of the melody", () => {
    const file = parseUltrastar(song([": 0 4 0 sung", "F 4 4 0 spoken", "R 8 4 0 rap", "G 12 4 0 gold rap"]));
    expect(file.lines[0].map((s) => s.kind)).toEqual(["normal", "free", "rap", "rap"]);
    expect(file.notes).toHaveLength(1);
  });

  it("counts beats from each line's start in RELATIVE mode", () => {
    const file = parseUltrastar(song([": 0 4 0 one", "- 8 20", ": 0 4 0 two"], ["#BPM:300", "#GAP:0", "#RELATIVE:YES"]));
    expect(file.lines[1][0].start).toBeCloseTo(20 * 0.05);
  });

  it("reads both parts of a duet", () => {
    const file = parseUltrastar(song(["P1", ": 0 4 0 me", "P2", ": 2 4 0 you"]));
    expect(file.lines.map((l) => l[0].text)).toEqual(["me", "you"]);
  });

  it("stops at E and gives nothing without a valid BPM", () => {
    expect(parseUltrastar(song([": 0 4 0 a", "E", ": 10 4 0 after"])).lines.flat()).toHaveLength(1);
    expect(parseUltrastar(song([": 0 4 0 a"], ["#GAP:0"]))).toEqual({ lines: [], notes: [], recording: null });
  });
});

describe("alignToMelody", () => {
  /** A seeded random (mulberry32). */
  const seeded = (seed: number) => () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  /** Two minutes of sung phrases: notes with random lengths and gaps. */
  const melody = (seed: number, pitch: (i: number, r: () => number) => number) => {
    const r = seeded(seed);
    const notes: RefNote[] = [];
    for (let t = 2, i = 0; t < 120; i++) {
      const len = 0.2 + r() * 0.5;
      notes.push({ start: t, end: t + len, midi: pitch(i, r) });
      t += len + (r() < 0.15 ? 2 + r() * 3 : 0.05 + r() * 0.4); // a breath now and then
    }
    return notes;
  };
  const file = (notes: RefNote[]): UsFile => ({ lines: [], notes, recording: null });
  /** What the app hears: the same melody `shift` s later, a little blurred, with notes missed. */
  const heard = (notes: RefNote[], shift: number, seed = 9) => {
    const r = seeded(seed);
    return notes.filter(() => r() > 0.25).map((n) => ({ start: n.start + shift + (r() - 0.5) * 0.04, end: n.end + shift, midi: n.midi + (r() < 0.1 ? 12 : 0) }));
  };

  it("finds the shift of a varied melody", () => {
    const notes = melody(1, (_, r) => 55 + Math.floor(r() * 14));
    expect(alignToMelody(file(notes), heard(notes, 3.2))).toBeCloseTo(3.2, 1);
    expect(alignToMelody(file(notes), heard(notes, -6.5))).toBeCloseTo(-6.5, 1);
  });

  it("finds the shift of a melody sung on one note, from its rhythm", () => {
    // Pitch can't tell shifts apart here: every shift matches it.
    const notes = melody(2, () => 60);
    expect(alignToMelody(file(notes), heard(notes, 0))).toBeCloseTo(0, 1);
    expect(alignToMelody(file(notes), heard(notes, 8.2))).toBeCloseTo(8.2, 1);
  });

  it("is unsure about another performance of the song", () => {
    const notes = melody(3, (_, r) => 55 + Math.floor(r() * 14));
    const other = melody(4, (_, r) => 55 + Math.floor(r() * 14));
    expect(alignToMelody(file(notes), other)).toBeNull();
  });

  it("waits for enough melody", () => {
    const notes = melody(5, (_, r) => 55 + Math.floor(r() * 14));
    expect(alignToMelody(file(notes), heard(notes, 1).filter((n) => n.end < 12))).toBeNull();
  });
});

describe("toLines", () => {
  it("joins syllables into words, holds '~', and shifts by the offset", () => {
    const file = parseUltrastar(song([": 0 4 0 Hel", ": 4 4 0 lo ", ": 8 4 0 ~", ": 12 4 0 world", "- 20", ": 24 4 0 Next"]));
    const lines = toLines(file, 2);
    expect(lines[0].text).toBe("Hello world");
    const [hello, world] = lines[0].words;
    expect(hello.start).toBeCloseTo(3);
    expect(hello.end).toBeCloseTo(1 + 12 * 0.05 + 2); // held through the "~"
    expect(world.start).toBeCloseTo(1 + 12 * 0.05 + 2);
    expect(lines[0].next).toBeCloseTo(lines[1].start);
  });
});
