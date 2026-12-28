import { describe, expect, it } from "vitest";
import { lineAt, parseLrc } from "./lrc";

describe("parseLrc", () => {
  it("reads timed lines in order, skipping empty ones and tags", () => {
    const lines = parseLrc(["[ar: Artist]", "[00:12.50]Second line", "[00:05.00]First  line", "[00:20.00]", "[00:30.00]Third"].join("\n"));
    expect(lines.map((l) => [l.start, l.text])).toEqual([
      [5, "First line"],
      [12.5, "Second line"],
      [30, "Third"],
    ]);
    // `next` skips the empty line at 20 s.
    expect(lines[1].next).toBe(30);
  });

  it("repeats a line with several time stamps", () => {
    const lines = parseLrc("[00:10.00][01:10.00]Chorus\r\n[00:20.00]Verse");
    expect(lines.map((l) => [l.start, l.text])).toEqual([
      [10, "Chorus"],
      [20, "Verse"],
      [70, "Chorus"],
    ]);
  });

  it("applies [offset:] (milliseconds, positive means earlier)", () => {
    expect(parseLrc("[offset:+500]\n[00:10.00]Hi")[0].start).toBe(9.5);
  });

  it("uses per-word times from enhanced LRC", () => {
    const [line] = parseLrc("[00:01.00]<00:01.00>Hello <00:01.80>big <00:02.40>world\n[00:05.00]Next");
    expect(line.text).toBe("Hello big world");
    expect(line.words.map((w) => [w.text, w.start, w.end])).toEqual([
      ["Hello", 1, 1.8],
      ["big", 1.8, 2.4],
      ["world", 2.4, 2.4 + 1.2],
    ]);
  });

  it("spreads the wipe over the words, without running into the next line", () => {
    const [line] = parseLrc("[00:00.00]a very long line of lyrics sung quite slowly here\n[00:01.00]Next");
    expect(line.end).toBeLessThanOrEqual(1);
    expect(line.words[0].start).toBe(0);
    for (let i = 1; i < line.words.length; i++) expect(line.words[i].start).toBeCloseTo(line.words[i - 1].end);
  });

  it("doesn't stretch a short line over an instrumental break", () => {
    const [line] = parseLrc("[00:00.00]Oh yeah\n[00:30.00]After the solo");
    expect(line.end).toBeLessThan(3);
  });
});

describe("lineAt", () => {
  const lines = parseLrc("[00:05.00]One\n[00:10.00]Two\n[00:15.00]Three");
  it("finds the line that has started last", () => {
    expect(lineAt(lines, 11)).toBe(1);
    expect(lineAt(lines, 15)).toBe(2);
    expect(lineAt(lines, 99)).toBe(2);
  });
  it("is before the first line at the start", () => {
    expect(lineAt(lines, 1)).toBeLessThan(0);
  });
});
