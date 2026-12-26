import { describe, expect, it } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import type { PagePeer } from "@/lib/keeperbook/types";
import { DEFAULT_PREFERENCES, readPreferences } from "@/lib/keeperbook/ui/preferences";
import { keepChoices } from "@/lib/pen-only";
import { barPlace } from "./floating-bar";
import { headerRoom } from "./page-header";
import { peopleOf } from "./people";
import { pictureBox } from "./pictures";
import { continuedTitle } from "./save-state";

const peer = (actorId: string, name: string, clientId = actorId): PagePeer => ({
  actorId,
  clientId,
  name,
  elementId: null,
});

describe("the parts of a page's window", () => {
  it("reads what the device remembers piece by piece, whatever stands there", () => {
    expect(readPreferences("nobody")).toEqual(DEFAULT_PREFERENCES);
    writeCookie("keeper_keeperbook_torn=%7B; path=/");
    expect(readPreferences("torn")).toEqual(DEFAULT_PREFERENCES);
    const pens = [
      { ink: "violet", width: 2.4 },
      { ink: "teal", width: 8 },
    ];
    keepChoices("mia", { pens, pen: 7, leftHanded: true });
    const read = readPreferences("mia");
    expect(read.pens).toEqual([
      DEFAULT_PREFERENCES.pens[0],
      { ink: "teal", width: 8 },
      DEFAULT_PREFERENCES.pens[2],
    ]);
    expect(read).toMatchObject({ pen: 0, leftHanded: true, hideWhileWriting: true });
  });

  it("calls people by the shortest name that tells them apart, once for each person", () => {
    const here = [
      peer("a", "Ada North"),
      peer("b", "Ada Nash"),
      peer("c", "Leo West"),
      peer("c", "Leo West", "c2"),
    ];
    const { people } = peopleOf(here, new Map());
    expect(people.map((one) => one.short)).toEqual(["Ada Na", "Ada No", "Leo"]);
  });

  it("keeps a person's sign while others come and go", () => {
    const first = peopleOf([peer("m", "Mia")], new Map());
    const crowd = "abcdef".split("").map((id) => peer(id, id));
    const then = peopleOf([...crowd, peer("m", "Mia")], first.signs);
    expect(then.signs.get("m")).toEqual(first.signs.get("m"));
    expect(new Set(then.people.map((one) => one.sign)).size).toBe(7);
  });

  it("numbers a page that goes on", () => {
    expect(continuedTitle("North ridge")).toBe("North ridge · 2");
    expect(continuedTitle("North ridge · 9")).toBe("North ridge · 10");
  });

  it("keeps a bar over its box on the screen, below it when the header is in the way", () => {
    const area = { width: 800, height: 600 };
    const bar = { width: 200, height: 52 };
    const at = (x: number, y: number, width: number, height: number) =>
      barPlace({ x, y, width, height }, bar, area, 64);
    expect(at(300, 300, 100, 40)).toEqual({ left: 250, top: 236 });
    expect(at(0, 80, 100, 40)).toEqual({ left: 12, top: 132 });
    expect(at(780, 0, 20, 600)).toEqual({ left: 588, top: 536 });
  });

  it("covers nothing that stands at the page's foot", () => {
    const box = { x: 0, y: 0, width: 300, height: 390 };
    const area = { width: 852, height: 393 };
    const bar = { width: 200, height: 52 };
    expect(barPlace(box, bar, area, 64).top).toBe(393 - 52 - 12);
    expect(barPlace(box, bar, area, 64, 98).top).toBe(393 - 52 - 12 - 98);
  });

  it("puts a picture inside the page", () => {
    const put = (width: number, height: number, x: number, y: number) =>
      pictureBox({ width, height }, { x, y }, 1200);
    expect(put(2000, 1000, 10, 20)).toEqual({ x: 0, y: 0, w: 600, h: 300 });
    expect(put(300, 200, 1190, 500)).toEqual({ x: 900, y: 400, w: 300, h: 200 });
  });

  it("drops words before it drops buttons", () => {
    const rooms = [1280, 960, 959, 700, 699, 440, 439].map(headerRoom);
    expect(rooms.join(" ")).toBe("wide wide narrow narrow slim slim tiny");
  });
});
