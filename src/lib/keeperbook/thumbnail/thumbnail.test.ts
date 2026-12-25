import { afterEach, describe, expect, it, vi } from "vitest";
import { parsePage, writeElement } from "../format";
import { inkColor } from "../page-style";
import type { InkName, StrokeKind } from "../types";
import { drawPage } from "./draw";
import { createThumbnailStudio, type Thumbnail } from "./studio";
import { topOfPage } from "./top-of-page";
import { type Run, wordLines } from "./words";

const band = (id: string, inner = "") => `<section id="${id}">\n${inner}</section>\n`;
const pageOf = (bands: string, template = "blank") =>
  `<!doctype html>\n<html lang="en" data-keeper-page="1">\n<head>\n<title>Tuesday</title>\n</head>\n<body>\n<main class="page ${template}" data-template="${template}" style="width:1200px">\n${bands}</main>\n</body>\n</html>\n`;

describe("the top of a page", () => {
  it("is a page of its own with the bands that are seen", () => {
    const text = pageOf(Array.from({ length: 400 }, (_, i) => band(`b${i}`)).join(""), "ruled");
    const top = parsePage(topOfPage(text, 800));
    expect(top.bands[0].id).toBe("b0");
    expect(top.bands.length).toBeGreaterThanOrEqual(20);
    expect(top.bands.length).toBeLessThan(40);
    expect(top.meta).toMatchObject({ title: "Tuesday", template: "ruled", width: 1200 });
  });

  it("leaves a short page as it is", () => {
    const text = pageOf(band("b0"));
    expect(topOfPage(text, 800)).toBe(text);
  });
});

describe("the words of a box in lines", () => {
  /** Ten units a letter. */
  const measure = (text: string) => text.length * 10;
  const lines = (html: string, width = 100, most = 20) =>
    wordLines(html, width, most, 30, measure).map((line) =>
      line.runs.map((run) => run.text).join(""),
    );

  it("wraps between words, breaks at a break, and cuts a word longer than the box", () => {
    expect(lines("one two three")).toEqual(["one two ", "three"]);
    expect(lines("one<br><br>two")).toEqual(["one", "", "two"]);
    expect(lines("abcdefghijklmno")).toEqual(["abcdefghij", "klmno"]);
  });

  it("stops at the last line that is seen", () => {
    expect(lines("a<br>b<br>c<br>d", 100, 2)).toEqual(["a", "b"]);
  });

  it("knows bold words, lists and what is ticked off", () => {
    const [first] = wordLines("a <b>bold</b> word", 400, 9, 30, measure);
    expect(first.runs.map((run: Run) => [run.text, run.bold])).toEqual([
      ["a ", false],
      ["bold", true],
      [" word", false],
    ]);
    const list = wordLines(
      'Buy<ul class="todo"><li>bread</li><li class="done">milk</li></ul>then go',
      400,
      9,
      30,
      measure,
    );
    expect(list.map(({ bullet, indent }) => [bullet, indent])).toEqual([
      [null, 0],
      ["todo", 1],
      ["done", 1],
      [null, 0],
    ]);
  });

  it("runs and loads nothing", () => {
    const image = vi.spyOn(window, "Image");
    const html =
      '<img src="https://example.org/x.png" onerror="window.ran = 1"><script>ran = 1</script>ok';
    expect(lines(html).join("")).toContain("ok");
    expect(image).not.toHaveBeenCalled();
    expect("ran" in window).toBe(false);
  });
});

/** A canvas that writes down what is filled, in which colour and where. */
function recorder() {
  const filled: { what: string; color: unknown; x: number; y: number }[] = [];
  let origin = { x: 0, y: 0 };
  const stack: (typeof origin)[] = [];
  const ctx: Record<string, unknown> = {
    save: () => stack.push(origin),
    restore: () => {
      origin = stack.pop() ?? origin;
    },
    translate: (x: number, y: number) => {
      origin = { x: origin.x + x, y: origin.y + y };
    },
    measureText: (text: string) => ({ width: text.length * 10 }),
    fill: () => filled.push({ what: "path", color: ctx.fillStyle, ...origin }),
    fillRect: (x: number, y: number) => filled.push({ what: "rect", color: ctx.fillStyle, x, y }),
    fillText: (what: string, x: number, y: number) =>
      filled.push({ what, color: ctx.fillStyle, x, y }),
    drawImage: (_: unknown, x: number, y: number) =>
      filled.push({ what: "picture", color: null, x, y }),
  };
  for (const name of ["beginPath", "moveTo", "lineTo", "arc", "closePath", "stroke", "roundRect"]) {
    ctx[name] = () => {};
  }
  return { ctx: ctx as unknown as CanvasRenderingContext2D, filled };
}

describe("drawing a page", () => {
  const stroke = (id: string, ink: InkName, y = 0, kind: StrokeKind = "pen", width = 2.4) =>
    writeElement({
      type: "stroke",
      kind,
      id,
      rev: 1,
      band: "",
      ink,
      width,
      x: 100,
      y,
      points: [0, 0, 500, 0, 1000, 200],
      pressure: null,
    });
  const box = { rev: 1, band: "", x: 80, y: 10 };
  const text = pageOf(
    band("b0") +
      band("b1", stroke("pen0000001", "blue", 5)) +
      band(
        "b2",
        writeElement({
          ...box,
          type: "text",
          id: "text000001",
          w: 420,
          ink: "red",
          size: "body",
          html: "Words",
        }) +
          stroke("mark000001", "mark", 0, "marker", 32) +
          writeElement({
            ...box,
            type: "image",
            id: "pict000001",
            x: 600,
            y: 0,
            w: 320,
            h: 200,
            src: "assets/a.png",
            alt: "",
          }),
      ) +
      Array.from({ length: 30 }, (_, i) => band(`c${i}`)).join("") +
      band("far", stroke("far0000001", "green")),
  );
  const calm = { breathe: async () => {} };

  it("puts every element where it stands on the page, in its ink, marks below words and ink", async () => {
    const { ctx, filled } = recorder();
    const close = vi.fn();
    const whole = await drawPage(ctx, parsePage(text), {
      theme: "dark",
      height: 800,
      finest: 3,
      picture: async () => ({ close }) as unknown as ImageBitmap,
      pace: calm,
    });
    expect(whole).toBe(true);
    expect(close).toHaveBeenCalled();
    const drawn = filled.slice(1);
    expect(drawn.find((one) => one.color === inkColor("blue", "dark"))).toMatchObject({
      x: 100,
      y: 45,
    });
    expect(drawn.find((one) => one.what === "Words")).toMatchObject({
      color: inkColor("red", "dark"),
      x: 80,
    });
    expect(drawn.find((one) => one.what === "picture")).toMatchObject({ x: 600, y: 80 });
    const at = (color: string) => drawn.findIndex((one) => one.color === color);
    expect(at(inkColor("mark", "dark"))).toBeLessThan(at(inkColor("red", "dark")));
    expect(at(inkColor("red", "dark"))).toBeLessThan(at(inkColor("blue", "dark")));
    // What lies below the picture is not drawn.
    expect(at(inkColor("green", "dark"))).toBe(-1);
  });

  it("says when a picture was not at hand", async () => {
    const { ctx } = recorder();
    const options = {
      theme: "light",
      height: 800,
      finest: 3,
      picture: async () => null,
      pace: calm,
    } as const;
    expect(await drawPage(ctx, parsePage(text), options)).toBe(false);
  });
});

describe("the studio", () => {
  const picture = (bytes = 10, whole = true): Thumbnail => ({
    image: new Blob([new Uint8Array(bytes)]),
    template: "dots",
    whole,
  });
  const never = new AbortController().signal;
  afterEach(() => vi.restoreAllMocks());

  /** Orders whose drawing ends when the test says so. */
  function desk(studio = createThumbnailStudio({ atOnce: 2, bytes: 1000 })) {
    const begun: string[] = [];
    const finish = new Map<string, () => void>();
    const order = (key: string, signal: AbortSignal = never) =>
      studio.order(
        {
          key,
          draw: () => {
            begun.push(key);
            return new Promise((resolve) => finish.set(key, () => resolve(picture())));
          },
        },
        signal,
      );
    return { studio, begun, finish, order };
  }

  it("draws a few at a time, the latest wish first", async () => {
    const { begun, finish, order } = desk();
    const first = order("a");
    void order("b");
    void order("c");
    void order("d");
    expect(begun).toEqual(["a", "b"]);
    finish.get("a")?.();
    await first;
    await vi.waitFor(() => expect(begun).toEqual(["a", "b", "d"]));
  });

  it("never begins what went out of sight, and rejects it", async () => {
    const { begun, finish, order } = desk();
    const a = order("a");
    void order("b");
    const gone = new AbortController();
    const c = order("c", gone.signal);
    gone.abort();
    await expect(c).rejects.toThrow();
    finish.get("a")?.();
    await a;
    await Promise.resolve();
    expect(begun).toEqual(["a", "b"]);
  });

  it("gives the same picture without drawing it again", async () => {
    const { studio, begun, finish, order } = desk();
    const a = order("a");
    finish.get("a")?.();
    const drawn = await a;
    expect(await order("a")).toBe(drawn);
    expect(studio.peek("a")).toBe(drawn);
    expect(begun).toEqual(["a"]);
  });

  it("draws again what was not whole", async () => {
    const studio = createThumbnailStudio({ atOnce: 1, bytes: 1000 });
    const draw = vi.fn(async () => picture(10, false));
    await studio.order({ key: "a", draw }, never);
    await studio.order({ key: "a", draw }, never);
    expect(draw).toHaveBeenCalledTimes(2);
  });

  it("keeps no more than its bound, the longest unused goes first", async () => {
    const studio = createThumbnailStudio({ atOnce: 1, bytes: 25 });
    const make = (key: string) => studio.order({ key, draw: async () => picture(10) }, never);
    await make("a");
    await make("b");
    studio.peek("a");
    await make("c");
    expect(["a", "b", "c"].map((key) => studio.peek(key) !== null)).toEqual([true, false, true]);
  });

  it("goes on after a drawing that failed", async () => {
    const studio = createThumbnailStudio({ atOnce: 1, bytes: 1000 });
    const failing = studio.order({ key: "a", draw: () => Promise.reject(new Error("no")) }, never);
    const next = studio.order({ key: "b", draw: async () => picture() }, never);
    await expect(failing).rejects.toThrow("no");
    expect(await next).not.toBeNull();
  });
});
