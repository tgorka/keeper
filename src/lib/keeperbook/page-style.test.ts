import { describe, expect, it } from "vitest";
import { INK_COLORS, inkColor, MARKER_COLORS, PAGE_STYLE } from "./page-style";
import { paperLines, TEMPLATE_IDS, TEMPLATES } from "./templates";
import { INKS, type InkName, MARKERS } from "./types";

describe("the page's own style", () => {
  it("is one line that loads nothing and cannot end its tag", () => {
    expect(PAGE_STYLE).not.toMatch(/[\n\r<]|@import|https?:\/\/(?!www\.w3\.org\/2000\/svg)/);
    expect(PAGE_STYLE.length).toBeLessThan(8 * 1024);
  });

  it("has every ink, for light and dark paper and for a chosen one", () => {
    for (const name of [...INKS, ...MARKERS]) {
      const [light, dark] = { ...INK_COLORS, ...MARKER_COLORS }[name];
      expect(PAGE_STYLE.split(`--${name}:${light}`)).toHaveLength(2);
      expect(PAGE_STYLE.split(`--${name}:${dark}`)).toHaveLength(3);
      expect([inkColor(name, "light"), inkColor(name, "dark")]).toEqual([light, dark]);
    }
    expect(inkColor("plaid" as InkName, "light")).toBe(INK_COLORS.ink[0]);
  });

  it("knows every template", () => {
    for (const id of TEMPLATE_IDS) if (id !== "blank") expect(PAGE_STYLE).toContain(`.${id}`);
  });
});

describe("paperLines", () => {
  const size = { width: 1200, height: 400 };
  it("draws the lines of the design", () => {
    expect(paperLines("ruled", size).map((line) => line.y1)).toEqual([
      120, 160, 200, 240, 280, 320, 360,
    ]);
    expect(paperLines("narrow", size)[1].y1).toBe(140);
    expect(paperLines("ruled", size)[0]).toMatchObject({ x1: 60, x2: 1140, tone: "guide" });
    expect(paperLines("blank", size)).toEqual([]);
  });

  it("draws only whole staves and repeats columns in each half of a wide page", () => {
    expect(paperLines("music", { width: 1200, height: 240 })).toHaveLength(5);
    expect(paperLines("music", { width: 1200, height: 280 })).toHaveLength(10);
    const wide = paperLines("cornell", { width: 2400, height: 160 });
    expect(wide.filter((line) => line.x1 === line.x2).map((line) => line.x1)).toEqual([320, 1520]);
  });

  it("gives a part of the page exactly what the whole has there", () => {
    const tall = { width: 1200, height: 2000 };
    for (const id of TEMPLATE_IDS) {
      const level = (line: { y1: number; y2: number }) => line.y1 === line.y2;
      const whole = paperLines(id, tall).filter(
        (line) => level(line) && line.y1 >= 500 && line.y1 <= 900,
      );
      expect(paperLines(id, tall, 500, 900).filter(level), TEMPLATES[id].name).toEqual(whole);
    }
  });
});
