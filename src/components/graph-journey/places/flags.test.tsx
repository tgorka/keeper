/**
 * The pinned places' flags (epic-journey-places, E06-REQ-01…04, E06-REQ-11, OKR-7): what a press on
 * each part does, a clock that ticks alone, a refusal said at its flag, the menu by mouse, key and a
 * long press, what is announced, and axe in the three forms.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LONG_PRESS_MS } from "@/hooks/use-long-press";
import { placesFixture } from "../../../../dev/river-places-fixture";
import type { PlaceReading } from "./contract";
import { clockText, type Flag, PinButton, PlaceFlags, ReplaceFlag } from "./flags";
import { placesLayout } from "./slots";

const NOW = Date.UTC(2026, 11, 22, 9, 0, 0);

const fixture = (over: Partial<Record<number, Partial<Flag> | null>> = {}): (Flag | null)[] =>
  placesFixture(NOW)
    .slice(0, 5)
    .map((place, slot) => {
      const changed = over[slot];
      if (changed === null) return null;
      return {
        slot,
        key: place.id,
        title: place.title,
        icon: place.icon,
        cloth: place.cloth,
        reading: place.reading,
        here: false,
        away: null,
        ...changed,
      };
    });

const boxesAt = (width: number, height: number, flags: readonly (Flag | null)[]) =>
  placesLayout({
    width,
    height,
    filled: flags.map((flag) => flag !== null),
    rightSlots: 4,
    sources: false,
    bottomReserve: 0,
  }).flags;

function up(flags = fixture(), size: [number, number] = [1500, 900]) {
  const props = { motion: false, onGo: vi.fn(), onReading: vi.fn(), onMenu: vi.fn() };
  const of = (next: readonly (Flag | null)[]) => (
    <PlaceFlags flags={next} boxes={boxesAt(...size, next)} {...props} />
  );
  const view = render(of(flags));
  return { ...props, ...view, now: (next: readonly (Flag | null)[]) => view.rerender(of(next)) };
}

const button = (name: string | RegExp) => screen.getByRole("button", { name });
const group = () => screen.getByRole("group", { name: "Pinned places" });

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(NOW);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("a flag's two buttons", () => {
  it("goes to the place from the cloth and stays for the reading's own act", async () => {
    const pause = vi.fn(() => null);
    const flags = fixture();
    const live = flags[0]?.reading as PlaceReading;
    const { onGo, onReading } = up(
      fixture({
        0: { reading: { ...live, act: { id: "p", label: "Pause", icon: "pause", run: pause } } },
      }),
    );
    fireEvent.click(button("Go to Recordings"));
    expect(onGo).toHaveBeenCalledExactlyOnceWith(0);
    await act(async () => {
      fireEvent.click(button("Recording, 12 minutes 41 seconds. Pause"));
    });
    expect(pause).toHaveBeenCalledOnce();
    expect(onReading).not.toHaveBeenCalled();
    fireEvent.click(button("3 unread"));
    expect(onReading).toHaveBeenCalledExactlyOnceWith(1);
    expect(onGo).toHaveBeenCalledOnce();
  });

  it("stands in slot order, two a flag, and draws nothing for an empty slot", () => {
    up(fixture({ 2: null }));
    expect(
      within(group())
        .getAllByRole("button")
        .map((one) => one.getAttribute("aria-label")),
    ).toEqual([
      "Go to Recordings",
      "Recording, 12 minutes 41 seconds. Pause recording",
      "Go to Messages",
      "3 unread",
      "Go to Notifications",
      "2 new",
      "Go to Sync",
      "2 conflicts",
    ]);
  });

  it("marks where the person stands, and pressing it there goes nowhere", () => {
    const { onGo } = up(fixture({ 1: { here: true } }));
    const here = button("Go to Messages");
    expect(here).toHaveAttribute("aria-current", "location");
    fireEvent.click(here);
    expect(onGo).not.toHaveBeenCalled();
    expect(here).toHaveFocus();
  });

  it("says why a place cannot be opened, and offers its menu", () => {
    const why = "neuradrive is not on this device.";
    const { onGo, onReading, onMenu } = up(fixture({ 1: { away: why } }));
    expect(screen.queryByText("3 unread")).toBeNull();
    fireEvent.click(button("Not here now"));
    expect(screen.getByRole("alert")).toHaveTextContent(why);
    expect(onMenu).toHaveBeenCalledExactlyOnceWith(expect.anything(), 1);
    fireEvent.click(button("Go to Messages"));
    expect(onMenu).toHaveBeenCalledTimes(2);
    expect(onGo).not.toHaveBeenCalled();
    expect(onReading).not.toHaveBeenCalled();
  });
});

describe("the clock", () => {
  it("writes minutes and seconds, and hours once there is one", () => {
    expect(clockText({ baseMs: 0, sinceMs: null }, NOW)).toBe("0:00");
    expect(clockText({ baseMs: 721_000, sinceMs: NOW - 40_900 }, NOW)).toBe("12:41");
    expect(clockText({ baseMs: 3_729_000, sinceMs: null }, NOW)).toBe("1:02:09");
    // A device clock set back never runs a recording backwards past what it had.
    expect(clockText({ baseMs: 5_000, sinceMs: NOW + 60_000 }, NOW)).toBe("0:05");
  });

  it("runs once a second and changes one text, and stands still while paused", () => {
    up(
      fixture({
        2: {
          reading: {
            tone: "live",
            text: "Paused",
            clock: { baseMs: 65_000, sinceMs: null },
          },
        },
      }),
    );
    expect(screen.getByText("12:41")).toBeInTheDocument();
    const seen: MutationRecord[] = [];
    const watch = new MutationObserver((records) => seen.push(...records));
    watch.observe(group(), {
      subtree: true,
      childList: true,
      attributes: true,
      characterData: true,
    });
    act(() => vi.advanceTimersByTime(1000));
    seen.push(...watch.takeRecords());
    watch.disconnect();
    expect(screen.getByText("12:42")).toBeInTheDocument();
    expect(seen.map(({ type }) => type)).toEqual(["characterData"]);
    act(() => vi.advanceTimersByTime(20_000));
    expect(screen.getByText("13:02")).toBeInTheDocument();
    expect(screen.getByText("1:05").closest(".place-text")).toHaveTextContent("Paused 1:05");
  });

  it("keeps one interval for all, none while hidden, and is right again when seen", () => {
    const running = fixture()[0]?.reading as PlaceReading;
    const start = vi.spyOn(window, "setInterval");
    const stop = vi.spyOn(window, "clearInterval");
    const { unmount } = up(
      fixture({ 3: { reading: { ...running, clock: { baseMs: 0, sinceMs: NOW } } } }),
    );
    expect(start).toHaveBeenCalledOnce();
    const visible = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(stop).toHaveBeenCalledOnce();
    act(() => vi.advanceTimersByTime(60_000));
    expect(screen.getByText("12:41")).toBeInTheDocument();
    visible.mockReturnValue("visible");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(screen.getByText("13:41")).toBeInTheDocument();
    expect(screen.getByText("1:00")).toBeInTheDocument();
    unmount();
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("an act that does not", () => {
  const acting = (over: Partial<NonNullable<PlaceReading["act"]>>) =>
    fixture({
      2: {
        reading: {
          tone: "quiet",
          text: "Soft shade",
          icon: "sun",
          act: { id: "light", label: "Change the light", run: () => null, ...over },
        },
      },
    });
  const press = async () => {
    await act(async () => {
      fireEvent.click(button("Soft shade. Change the light"));
    });
  };

  it("says its refusal at the flag for six seconds", async () => {
    up(acting({ run: async () => "The disk is full." }));
    await press();
    const said = screen.getByRole("alert");
    expect(said).toHaveTextContent("The disk is full.");
    expect(said.closest(".place-flag")).toHaveAttribute("data-slot", "2");
    act(() => vi.advanceTimersByTime(5_900));
    expect(screen.getByRole("alert")).toBeInTheDocument();
    act(() => vi.advanceTimersByTime(200));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says so when it fails without a sentence", async () => {
    up(acting({ run: () => Promise.reject(new Error("no")) }));
    await press();
    expect(screen.getByRole("alert")).toHaveTextContent("Change the light did not work.");
  });

  it("is not tried while it is off, and says why", async () => {
    const run = vi.fn();
    up(acting({ off: "Motion is off on this device.", run }));
    expect(button("Soft shade. Change the light")).toHaveAttribute("aria-disabled", "true");
    await press();
    expect(run).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("Motion is off on this device.");
  });

  it("runs once for two presses while it is on its way", async () => {
    let done = (_: null) => {};
    const run = vi.fn(
      () =>
        new Promise<null>((resolve) => {
          done = resolve;
        }),
    );
    up(acting({ run }));
    await press();
    await press();
    expect(run).toHaveBeenCalledOnce();
    await act(async () => done(null));
    await press();
    expect(run).toHaveBeenCalledTimes(2);
  });
});

describe("the menu", () => {
  it("opens for its slot from either button, in place of the browser's", () => {
    const { onMenu } = up();
    for (const name of ["Go to Notifications", "2 new"]) {
      // False: the browser's own menu was prevented.
      expect(fireEvent.contextMenu(button(name))).toBe(false);
    }
    expect(onMenu.mock.calls.map(([, slot]) => slot)).toEqual([3, 3]);
  });

  it("opens on a long press of a phone's cloth, which then does not go there", () => {
    const original = window.matchMedia;
    window.matchMedia = (query: string) =>
      ({
        matches: 390 <= Number(/max-width:\s*(\d+)px/.exec(query)?.[1] ?? 0),
        media: query,
        addEventListener: () => {},
        removeEventListener: () => {},
      }) as unknown as MediaQueryList;
    try {
      const { onMenu, onGo } = up(fixture(), [390, 800]);
      const cloth = button("Go to Messages");
      const at = { pointerId: 1, pointerType: "touch", clientX: 40, clientY: 700 };
      fireEvent.pointerDown(cloth, at);
      act(() => vi.advanceTimersByTime(LONG_PRESS_MS));
      fireEvent.pointerUp(cloth, at);
      fireEvent.click(cloth);
      expect(onMenu).toHaveBeenCalledExactlyOnceWith(expect.anything(), 1);
      expect(onGo).not.toHaveBeenCalled();
      fireEvent.click(cloth);
      expect(onGo).toHaveBeenCalledExactlyOnceWith(1);
    } finally {
      window.matchMedia = original;
    }
  });
});

describe("what is said aloud", () => {
  const sync = (reading: PlaceReading) => fixture({ 4: { reading } });
  const status = () => screen.getByRole("status");

  it("is only a quiet place that now needs the person", () => {
    const { now } = up(sync({ tone: "warn", text: "2 conflicts" }));
    expect(status()).toBeEmptyDOMElement();
    now(sync({ tone: "live", text: "Sending 3 files" }));
    now(sync({ tone: "warn", text: "1 conflict" }));
    expect(status()).toBeEmptyDOMElement();
    now(sync({ tone: "quiet", text: "Up to date" }));
    now(sync({ tone: "fresh", text: "2 new" }));
    expect(status()).toBeEmptyDOMElement();
    now(sync({ tone: "quiet", text: "Up to date" }));
    now(sync({ tone: "warn", text: "Offline" }));
    expect(status()).toHaveTextContent("Sync: Offline");
    now(sync({ tone: "quiet", text: "Up to date" }));
    expect(status()).toBeEmptyDOMElement();
  });
});

describe("on a phone", () => {
  it("is one cloth a place, its reading heard with it and shown as a mark", () => {
    up(fixture(), [390, 800]);
    const cloths = within(group()).getAllByRole("button");
    expect(cloths).toHaveLength(5);
    expect(button("Go to Messages")).toHaveAccessibleDescription("3 unread");
    expect(cloths.map((cloth) => cloth.querySelector(".place-mark") !== null)).toEqual([
      true,
      true,
      false,
      true,
      true,
    ]);
  });
});

describe("motion", () => {
  it("is on the group for the cloths and the dot, and nothing moves without it", () => {
    const { container } = up();
    expect(container.querySelector(".place-flags")).toHaveAttribute("data-motion", "off");
    const css = readFileSync(resolve(__dirname, "places.css"), "utf8");
    const flags = css.slice(0, css.indexOf("A feature's stone (story 2) ──"));
    const moving = [...flags.matchAll(/([^{}]+)\{[^{}]*\banimation(?:-duration)?:[^{}]*\}/g)];
    expect(moving.length).toBeGreaterThan(2);
    for (const [, selector] of moving) expect(selector).toContain('[data-motion="on"]');
  });
});

describe("on the current stone", () => {
  it("pins and unpins, and never presses the stone under it", () => {
    const onToggle = vi.fn();
    const onStone = vi.fn();
    const view = (pinned: boolean) => (
      // biome-ignore lint/a11y/noStaticElementInteractions lint/a11y/useKeyWithClickEvents: the stone
      <div onClick={onStone}>
        <PinButton title="Harbor plan" pinned={pinned} onToggle={onToggle} />
      </div>
    );
    const { rerender } = render(view(false));
    fireEvent.click(button("Pin Harbor plan"));
    rerender(view(true));
    fireEvent.click(button("Pinned. Take the flag of Harbor plan down"));
    expect(onToggle).toHaveBeenCalledTimes(2);
    expect(onStone).not.toHaveBeenCalled();
  });

  it("asks which flag gives its place, and Escape is no answer", () => {
    const onReplace = vi.fn();
    const onCancel = vi.fn();
    const onMap = vi.fn();
    render(
      // biome-ignore lint/a11y/noStaticElementInteractions: the map's own keys
      <div onKeyDown={onMap}>
        <ReplaceFlag
          title="Harbor plan"
          flags={fixture()}
          onReplace={onReplace}
          onCancel={onCancel}
        />
      </div>,
    );
    const question = screen.getByRole("group", { name: /gives its place to Harbor plan/ });
    expect(within(question).getAllByRole("button")).toHaveLength(6);
    expect(button("Replace Recordings")).toHaveFocus();
    fireEvent.click(button("Replace Notifications"));
    expect(onReplace).toHaveBeenCalledExactlyOnceWith(3);
    fireEvent.keyDown(button("Replace Recordings"), { key: "Escape" });
    fireEvent.click(button("Cancel"));
    expect(onCancel).toHaveBeenCalledTimes(2);
    expect(onMap).not.toHaveBeenCalled();
  });
});

describe("axe (OKR-7)", () => {
  const violations = async (root: Element) => {
    vi.useRealTimers();
    const result = await axe.run(root, { resultTypes: ["violations"] });
    return result.violations.map(
      ({ id, nodes }) => `${id}: ${nodes.map((node) => node.target.join(" ")).join(", ")}`,
    );
  };

  for (const [form, width, height] of [
    ["full", 1500, 900],
    ["compact", 900, 700],
    ["phone", 390, 800],
  ] as const) {
    it(`finds nothing in the ${form} form`, async () => {
      const { container } = up(
        fixture({ 1: { here: true }, 3: { away: "tgdrive is not on this device." } }),
        [width, height],
      );
      expect(container.querySelectorAll(`[data-form="${form}"]`)).toHaveLength(5);
      expect(await violations(container)).toEqual([]);
    });
  }

  it("finds nothing in the pin control and the question which flag to replace", async () => {
    const { container } = render(
      <>
        <PinButton title="Harbor plan" pinned onToggle={() => {}} />
        <ReplaceFlag
          title="Harbor plan"
          flags={fixture()}
          onReplace={() => {}}
          onCancel={() => {}}
        />
      </>,
    );
    expect(await violations(container)).toEqual([]);
  });
});
