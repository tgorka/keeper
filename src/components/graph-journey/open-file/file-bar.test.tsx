/** What gives way in the bar over an open file before its title is cut, and that nothing moves meanwhile. */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileControl, FilePerson, FileRoom } from "@/lib/viewers/file-frame";
import { FileBar, type FrameFileControl } from "./file-bar";
import { createFrameStore } from "./frame-store";

const control = (id: string, more: Partial<FileControl> = {}): FileControl => ({
  id,
  label: id,
  icon: "·",
  run: () => {},
  ...more,
});
const ZOOM = { group: "zoom" };
const PAGE = [
  control("undo"),
  control("minus", { ...ZOOM, spare: true }),
  control("level", { ...ZOOM, icon: undefined, text: "100%" }),
  control("plus", { ...ZOOM, spare: true }),
];
const ADA: FilePerson = { id: "ada", name: "Ada North", ink: { light: "#111", dark: "#eee" } };

/** The line as a browser lays it out: 10 px a letter of the title, 40 a control or the badge, 90 the people, 400 what else. */
const LETTER = 10;
const lineOf = (title: Element) => title.closest(".journey-file-line") as HTMLElement;
let wide = 0;
const room = (title: Element) => {
  const line = lineOf(title);
  const taken =
    40 * line.querySelectorAll("button:not([aria-label=More]), .journey-file-badge").length +
    (line.querySelector(".journey-file-people") === null ? 0 : 90);
  return Math.max(0, wide - 400 - taken);
};
const wanted = (title: Element) => (title.textContent?.length ?? 0) * LETTER;

beforeEach(() => {
  const of = (name: "clientWidth" | "scrollWidth", width: (title: Element) => number) =>
    vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
      return this.matches(".journey-file-title") ? width(this) : 0;
    });
  of("clientWidth", (title) => Math.min(room(title), wanted(title)));
  of("scrollWidth", wanted);
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const bar = (width: number, title = "North ridge", at: FileRoom = "stone") => {
  const store = createFrameStore({ requestRoom: vi.fn(), openFile: vi.fn(), ask: vi.fn() });
  store.host.say({ badge: "PAGE" });
  const say = (more: object = {}) =>
    act(() => store.host.viewer.say({ title: { text: title }, controls: PAGE, ...more }));
  say();
  let down = false;
  const drawn = (to: number) => {
    wide = to;
    return (
      <FileBar
        store={store}
        room={at}
        rooms={["stone", "full"]}
        width={to}
        title="A file"
        back="Back to list"
        isDown={() => down}
        onBack={() => {}}
        onRoom={() => {}}
        onViews={() => {}}
      />
    );
  };
  const { rerender } = render(drawn(width));
  return {
    say,
    resize: (to: number) => rerender(drawn(to)),
    press: () => {
      down = true;
    },
    lift: () => {
      down = false;
      fireEvent.pointerUp(window);
    },
  };
};
const title = () => document.querySelector(".journey-file-title") as HTMLElement;
/** What stands on the title's line, without More. */
const stands = () => {
  const there = lineOf(title()).querySelectorAll("button:not([aria-label=More])");
  const names = [...there].map((one) => one.getAttribute("aria-label"));
  return [document.querySelector(".journey-file-badge") && "badge", ...names]
    .filter(Boolean)
    .join(" ");
};
const isCut = () => title().scrollWidth > title().clientWidth;

const ALL = "badge undo minus level plus";
const BARE = "undo minus level plus";
const LEAST = "undo level";

describe("the title of an open file", () => {
  it("has the badge go first and then what may go, and is cut last", () => {
    // 110 it wants, 400 is taken elsewhere, 200 by the badge and four controls.
    const { resize } = bar(710);
    expect([stands(), isCut()]).toEqual([ALL, false]);
    resize(709);
    expect([stands(), isCut()]).toEqual([BARE, false]);
    resize(669);
    expect([stands(), isCut()]).toEqual([LEAST, false]);
    resize(560);
    expect([stands(), isCut()]).toEqual([LEAST, true]);
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    expect(screen.getAllByRole("menuitem").map((one) => one.textContent)).toEqual([
      expect.stringContaining("minus"),
      expect.stringContaining("plus"),
    ]);
  });

  it("has it all back as soon as there is room", () => {
    const { resize } = bar(640);
    expect(stands()).toBe(LEAST);
    resize(670);
    expect(stands()).toBe(BARE);
    resize(710);
    expect(stands()).toBe(ALL);
  });

  it("changes nothing in the bar with every pixel of the width, however long the title is", async () => {
    const { resize } = bar(700, "A title that is far too long for any stone there is on the river");
    expect([stands(), isCut()]).toEqual([LEAST, true]);
    const changes = vi.fn();
    const watch = new MutationObserver(changes);
    watch.observe(document.querySelector(".journey-file-bar") as HTMLElement, {
      childList: true,
      subtree: true,
    });
    for (const width of [701, 702, 701, 700, 699, 700]) {
      await act(async () => resize(width));
      expect([stands(), isCut()]).toEqual([LEAST, true]);
    }
    watch.disconnect();
    expect(changes).not.toHaveBeenCalled();
  });

  it("comes to rest where an observer speaks at once and again", () => {
    const heard = new Set<() => void>();
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private readonly tell: () => void) {}
        observe() {
          heard.add(this.tell);
          this.tell();
        }
        unobserve() {}
        disconnect() {
          heard.delete(this.tell);
        }
      },
    );
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(1100);
    bar(640, "North ridge", "full");
    expect(stands()).toBe(LEAST);
    for (let i = 0; i < 5; i += 1) act(() => heard.forEach((tell) => void tell()));
    expect(heard.size).toBeGreaterThan(0);
    expect(stands()).toBe(LEAST);
  });
});

describe("the bar under a pen", () => {
  const people = () => document.querySelector(".journey-file-people");

  it("stays as it is while somebody comes, and settles when the pen is up", () => {
    const { say, press, lift } = bar(720);
    expect(stands()).toBe(ALL);
    press();
    say({ people: [ADA] });
    expect([stands(), people()]).toEqual([ALL, null]);
    lift();
    expect(people()).toHaveTextContent("Ada");
    expect([stands(), isCut()]).toEqual([LEAST, false]);
  });

  it("does the same while the viewer is busy", () => {
    const { say, resize } = bar(720);
    say({ busy: true, people: [ADA] });
    resize(640);
    expect([stands(), people()]).toEqual([ALL, null]);
    say({ people: [ADA] });
    expect(people()).toHaveTextContent("Ada");
    expect(stands()).toBe(LEAST);
  });
});

describe("frame-supplied Ask control (story 3.4)", () => {
  it("keeps Ask about this file under the finger while the text, its views and its people come", () => {
    vi.useFakeTimers();
    const store = createFrameStore({ requestRoom: vi.fn(), openFile: vi.fn(), ask: vi.fn() });
    const ask = vi.fn();
    const frameControls = [
      control("ask-about-file", { label: "Ask about this file", spare: true, run: ask }),
    ];
    wide = 1_200;
    render(
      <FileBar
        store={store}
        room="stone"
        rooms={["stone", "full"]}
        width={500}
        title="A file"
        back="Back to list"
        isDown={() => false}
        onBack={() => {}}
        onRoom={() => {}}
        onViews={() => {}}
        frameControls={frameControls}
      />,
    );
    const asks = () => screen.queryByRole("button", { name: "Ask about this file" });
    const pressed = asks() as HTMLElement;
    fireEvent.pointerDown(pressed, { pointerId: 1 });
    act(() =>
      store.host.viewer.say({
        title: { text: "A file with a name that is far too long for the bar it stands in" },
        controls: [...PAGE, ...Array.from({ length: 12 }, (_, at) => control(`tool-${at}`))],
        people: [ADA],
      }),
    );
    // The same button, and nothing but More behind it: what came stands before it.
    expect(asks()).toBe(pressed);
    expect(pressed.nextElementSibling).toBe(screen.getByRole("button", { name: "More" }));
    for (const before of [".journey-file-views", ".journey-file-people"]) {
      const came = document.querySelector(before) as HTMLElement;
      expect(came.compareDocumentPosition(pressed)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    }
    // Another finger's end is not this one's.
    fireEvent.pointerUp(window, { pointerId: 2 });
    act(() => vi.runAllTimers());
    expect(asks()).toBe(pressed);
    fireEvent.pointerUp(pressed, { pointerId: 1 });
    fireEvent.click(pressed);
    expect(ask).toHaveBeenCalledTimes(1);
    // The press is over: there is no room for it, and it waits under More.
    act(() => vi.runAllTimers());
    expect(asks()).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    expect(screen.getAllByRole("menuitem", { name: /Ask about this file/ })).toHaveLength(1);
    vi.useRealTimers();
  });

  it("lets go of a pressed control when the window is left with the finger down", () => {
    const store = createFrameStore({ requestRoom: vi.fn(), openFile: vi.fn(), ask: vi.fn() });
    const frameControls = [control("ask-about-file", { label: "Ask about this file" })];
    wide = 1_200;
    render(
      <FileBar
        store={store}
        room="stone"
        rooms={["stone", "full"]}
        width={500}
        title="A file"
        back="Back to list"
        isDown={() => false}
        onBack={() => {}}
        onRoom={() => {}}
        onViews={() => {}}
        frameControls={frameControls}
      />,
    );
    const asks = () => screen.queryByRole("button", { name: "Ask about this file" });
    fireEvent.pointerDown(asks() as HTMLElement, { pointerId: 1 });
    const many = Array.from({ length: 16 }, (_, at) => control(`tool-${at}`));
    act(() => store.host.viewer.say({ title: { text: "A file" }, controls: many }));
    expect(asks()).not.toBeNull();
    act(() => void window.dispatchEvent(new Event("blur")));
    expect(asks()).toBeNull();
  });

  it("fits Ask about this file through measurement and More overflow, forwarding keyboard origin without wiring FileBar isPress", () => {
    const onAsk = vi.fn();
    const store = createFrameStore({ requestRoom: vi.fn(), openFile: vi.fn(), ask: vi.fn() });
    store.host.say({ badge: "PAGE" });
    act(() => store.host.viewer.say({ title: { text: "North ridge" }, controls: PAGE }));
    const frameControls: FrameFileControl[] = [
      {
        id: "ask-about-file",
        label: "Ask about this file",
        icon: "?",
        hint: "Begins a new conversation about this. · Alt+A",
        keys: "Alt+A",
        spare: true,
        group: "frame-ask",
        run: () => onAsk({ keyboard: false }),
        runWithMeta: (_button, meta) => onAsk(meta),
      },
    ];
    const renderBar = (w: number) => {
      wide = w;
      return (
        <FileBar
          store={store}
          room="stone"
          rooms={["stone", "full"]}
          width={w}
          title="North ridge"
          back="Back to list"
          isDown={() => false}
          onBack={() => {}}
          onRoom={() => {}}
          onViews={() => {}}
          frameControls={frameControls}
        />
      );
    };

    const { rerender } = render(renderBar(820));
    const askBtn = screen.getByRole("button", { name: "Ask about this file" });
    expect(askBtn).toHaveAttribute("aria-keyshortcuts", "Alt+A");
    expect(askBtn).toHaveAttribute("title", expect.stringContaining("Alt+A"));
    // FileBar's own isPress handler ignores frameControls so River/OpenFile stays the single Alt+A owner.
    fireEvent.keyDown(askBtn, { key: "a", altKey: true });
    expect(onAsk).not.toHaveBeenCalled();

    // Pointer click (detail=1) forwards keyboard: false; keyboard click (detail=0) forwards keyboard: true.
    fireEvent.click(askBtn, { detail: 1 });
    expect(onAsk).toHaveBeenLastCalledWith({ keyboard: false });
    fireEvent.click(askBtn, { detail: 0 });
    expect(onAsk).toHaveBeenLastCalledWith({ keyboard: true });

    // Narrow bar moves spare Ask control into More overflow cleanly and preserves keyboard origin there too.
    rerender(renderBar(560));
    expect(screen.queryByRole("button", { name: "Ask about this file" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    const item = screen.getByRole("menuitem", { name: /Ask about this file/ });
    expect(item).toHaveAttribute("aria-keyshortcuts", "Alt+A");
    fireEvent.click(item, { detail: 0 });
    expect(onAsk).toHaveBeenLastCalledWith({ keyboard: true });

    fireEvent.click(screen.getByRole("button", { name: "More" }));
    fireEvent.click(screen.getByRole("menuitem", { name: /Ask about this file/ }), { detail: 1 });
    expect(onAsk).toHaveBeenLastCalledWith({ keyboard: false });
  });
});
