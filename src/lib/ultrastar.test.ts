import { describe, expect, it } from "vitest";
import { parseUltrastar, toLines } from "./ultrastar";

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
    expect(parseUltrastar(song([": 0 4 0 a"], ["#GAP:0"]))).toEqual({ lines: [], notes: [] });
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
