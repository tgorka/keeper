/**
 * An agent draws a panel anew while a person types in it: the focus, the caret and an open input method.
 * jsdom hides faults of focus, so the same is walked in Chromium (D-125).
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { keepScroll } from "@/components/a2ui/field-focus";
import { A2uiSurfaceHost } from "@/components/a2ui/surface-host";
import { resetA2uiAppForTest } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { type A2uiMirror, createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import { A2UI_GRAPH_CATALOG_ID } from "@/lib/stores/a2ui-transport";
import A2uiSurfaceView from "./surface-view";

const ID = "field_note";
type Parts = Record<string, unknown>[];
const NOTE = {
  id: "note",
  component: "TextField",
  label: "Note",
  value: { "@path": "/draft/note" },
};
const PLACE = {
  id: "place",
  component: "TextField",
  label: "Place",
  value: { "@path": "/draft/place" },
};
const SEND = {
  id: "send",
  component: "Button",
  label: "Send",
  action: { event: { name: "send" } },
};
const TICK = {
  id: "tick",
  component: "CheckBox",
  label: "Seen",
  value: { "@path": "/draft/seen" },
};
const PICK = {
  id: "pick",
  component: "ChoicePicker",
  label: "Tide",
  options: [
    { label: "Low", value: "low" },
    { label: "High", value: "high" },
  ],
  value: { "@path": "/draft/tide" },
};
const drawing = (...parts: Parts): Parts => [
  { id: "root", component: "Column", children: parts.map(({ id }) => id) },
  ...parts,
];

let mirror: A2uiMirror;
let store: ReturnType<typeof createMemoryA2uiTransport>;

async function open(components: Parts, state: Record<string, unknown> = {}) {
  store = createMemoryA2uiTransport();
  store.agent.upsert(ID, { components, state });
  await shows();
}

/** The panel under keeper's bar, over what `store` holds. */
async function shows() {
  resetA2uiAppForTest(store.transport);
  mirror = createA2uiMirror(store.transport, { report: vi.fn() });
  mirror.start();
  await act(async () => {
    render(
      <A2uiSurfaceHost surfaceId={ID} name="Note" layout="panel" dismissName="Dismiss surface">
        <A2uiSurfaceView mirror={mirror} surfaceId={ID} />
      </A2uiSurfaceHost>,
    );
    await import("@/components/a2ui/saved/panel-bar");
  });
  await screen.findByRole("button", { name: "Save state" });
}

const draw = (
  components: Parts,
  more: { state?: Record<string, unknown>; catalogId?: string } = {},
) =>
  act(async () => {
    store.agent.upsert(ID, { components, ...more });
  });
const field = (label = "Note") => screen.getByLabelText<HTMLInputElement>(label);
const bar = () => screen.getByRole("group", { name: "This panel’s state" });

/** The person is in the middle of a word. */
function typeIn(text: string, start: number, end = start, direction?: "forward" | "backward") {
  const input = field();
  input.focus();
  fireEvent.change(input, { target: { value: text } });
  input.setSelectionRange(start, end, direction);
  return input;
}

let said: string[] = [];
beforeEach(() => {
  said = [];
  vi.spyOn(console, "error").mockImplementation((...words) => {
    said.push(words.join(" "));
  });
});
afterEach(() => {
  cleanup();
  mirror.dispose();
  resetA2uiAppForTest();
  vi.restoreAllMocks();
  // A `flushSync` inside a drawing of React's own would be said there.
  expect(said).toEqual([]);
});

describe("a redraw while a person types", () => {
  it("gives the same field the focus, the caret and the selection again", async () => {
    await open(drawing(NOTE, SEND));
    const before = typeIn("four egrets", 2, 6, "backward");
    await draw(drawing(SEND, { ...NOTE, label: "Note" }, TICK));
    const after = field();
    expect(after).not.toBe(before);
    expect(after).toHaveFocus();
    expect(after.value).toBe("four egrets");
    expect([after.selectionStart, after.selectionEnd, after.selectionDirection]).toEqual([
      2,
      6,
      "backward",
    ]);
  });

  it("leaves no moment in which a key falls to the page", async () => {
    await open(drawing(NOTE));
    typeIn("four", 4);
    await act(async () => {
      store.agent.upsert(ID, { components: drawing(NOTE, TICK) });
      // The very task the batch came in: the next key would be written here.
      expect(field()).toHaveFocus();
      expect(screen.getByLabelText("Seen")).toBeInTheDocument();
    });
  });

  it("is never an empty panel either for whoever only reads it, whose scroll would go", async () => {
    await open(drawing(NOTE));
    await act(async () => {
      store.agent.upsert(ID, { components: drawing(NOTE, TICK) });
      // The very task the batch came in: whatever is painted next is whole.
      expect(screen.getByLabelText("Seen")).toBeInTheDocument();
    });
    expect(document.body).toHaveFocus();
  });

  it("finds the item of a list by its own place in it", async () => {
    const list = (label: string): Parts => [
      {
        id: "root",
        component: "List",
        children: { componentId: "count", path: "/state/birds" },
      },
      { id: "count", component: "TextField", label, value: { "@path": "seen" } },
    ];
    await open(list("Seen"), { birds: [{ seen: "1" }, { seen: "2" }] });
    screen.getAllByLabelText("Seen")[1]?.focus();
    await draw(list("Counted"), { state: { birds: [{ seen: "1" }, { seen: "2" }] } });
    expect(screen.getAllByLabelText("Counted")[1]).toHaveFocus();
  });

  it("keeps a tick and a choice under the keyboard", async () => {
    await open(drawing(TICK, PICK));
    act(() => field("Seen").focus());
    await draw(drawing(PICK, TICK));
    expect(field("Seen")).toHaveFocus();
    act(() => field("High").focus());
    await draw(drawing(TICK, PICK));
    expect(field("High")).toHaveFocus();
  });

  it("goes on in a panel that moved to the other catalogue", async () => {
    await open(drawing(NOTE));
    typeIn("four", 1);
    await draw(drawing(NOTE, TICK), { catalogId: A2UI_GRAPH_CATALOG_ID });
    expect(field()).toHaveFocus();
    expect(field().selectionStart).toBe(1);
  });

  /** Simulates WebKit zeroing `[data-a2ui-drawing]`'s scroll whenever a redraw empties its child box. */
  function clampScrollOnEmpty(box: HTMLElement) {
    const watch = new MutationObserver(() => {
      if (box.firstElementChild?.firstElementChild === null) {
        box.scrollTop = 0;
        box.scrollLeft = 0;
      }
    });
    watch.observe(box, { childList: true, subtree: true });
    // Also intercept synchronous removal inside React's commit, as WebKit clamps before observers run.
    const place = box.firstElementChild as HTMLElement;
    const origRemove = place.removeChild.bind(place);
    place.removeChild = (<T extends Node>(child: T): T => {
      const removed = origRemove(child);
      if (place.firstElementChild === null) {
        box.scrollTop = 0;
        box.scrollLeft = 0;
      }
      return removed;
    }) as typeof place.removeChild;
    return () => {
      watch.disconnect();
      place.removeChild = origRemove;
    };
  }

  it("keeps the drawing's scroll across redraws when WebKit zeroes an emptied box (typing and reading)", async () => {
    await open(drawing(NOTE, SEND));
    const box = document.querySelector<HTMLElement>("[data-a2ui-drawing]");
    expect(box).not.toBeNull();
    if (box === null) return;
    const stopClamp = clampScrollOnEmpty(box);
    try {
      // Typing while scrolled.
      box.scrollTop = 90;
      box.scrollLeft = 18;
      typeIn("mid-edit", 4);
      for (let i = 0; i < 4; i += 1) {
        await draw(drawing(NOTE, SEND, { id: `t${i}`, component: "Text", text: `Line ${i}` }));
      }
      expect(box.scrollTop).toBe(90);
      expect(box.scrollLeft).toBe(18);
      expect(field()).toHaveFocus();
      expect(field().selectionStart).toBe(4);

      // Reading while scrolled (nothing focused inside the drawing).
      (document.activeElement as HTMLElement | null)?.blur();
      box.scrollTop = 140;
      box.scrollLeft = 12;
      await draw(drawing(NOTE, TICK));
      expect(box.scrollTop).toBe(140);
      expect(box.scrollLeft).toBe(12);
      expect(document.body).toHaveFocus();
    } finally {
      stopClamp();
    }
  });

  it("carries a waiting scroll offset across rapid redraws and drops it on user wheel", async () => {
    await open(drawing(NOTE));
    const box = document.querySelector<HTMLElement>("[data-a2ui-drawing]");
    expect(box).not.toBeNull();
    if (box === null) return;

    // Stub animation frames so slow CI workers never race a 16 ms wall-clock rAF.
    const frames = new Map<number, FrameRequestCallback>();
    let nextFrame = 1;
    const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrame++;
      frames.set(id, cb);
      return id;
    });
    const cafSpy = vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames.delete(id);
    });
    const flushFrames = () => {
      const due = [...frames.entries()];
      frames.clear();
      for (const [, cb] of due) cb(16);
    };

    try {
      // Clamp scrollTop to 0 until `unlocked` becomes true, simulating a delayed layout height.
      let unlocked = true;
      let storedTop = 0;
      Object.defineProperty(box, "scrollTop", {
        configurable: true,
        get: () => storedTop,
        set: (v: number) => {
          storedTop = unlocked ? v : 0;
        },
      });
      box.scrollTop = 110;
      unlocked = false;
      await draw(drawing(NOTE, TICK));
      // First redraw could not apply 110 yet; its frame must still be waiting before redraw #2.
      expect(box.scrollTop).toBe(0);
      expect(frames.size).toBeGreaterThan(0);
      await draw(drawing(NOTE, SEND));
      expect(frames.size).toBeGreaterThan(0);
      unlocked = true;
      await act(async () => {
        flushFrames();
      });
      expect(box.scrollTop).toBe(110);

      // User wheel cancels a waiting restore so keeper never fights the person's scroll.
      box.scrollTop = 130;
      unlocked = false;
      await draw(drawing(NOTE, PICK));
      expect(box.scrollTop).toBe(0);
      expect(frames.size).toBeGreaterThan(0);
      fireEvent.wheel(box);
      unlocked = true;
      box.scrollTop = 25;
      await act(async () => {
        flushFrames();
      });
      expect(box.scrollTop).toBe(25);
    } finally {
      rafSpy.mockRestore();
      cafSpy.mockRestore();
    }
  });

  it("restores scroll after async repopulation and respects control vs box scroll keys", async () => {
    await open(drawing(NOTE, SEND));
    const drawingBox = document.createElement("div");
    drawingBox.setAttribute("data-a2ui-drawing", "async_scroll");
    const host = document.createElement("div");
    const controls = document.createElement("div");
    const input = document.createElement("input");
    const btn = document.createElement("button");
    controls.append(input, btn);
    drawingBox.append(host, controls);
    document.body.append(drawingBox);

    const keeper = keepScroll();
    try {
      // 1. Empty host repopulated asynchronously via MutationObserver; control keys inside box do NOT cancel it.
      drawingBox.scrollTop = 85;
      drawingBox.scrollLeft = 24;
      const restore = keeper.hold(host);
      expect(restore).not.toBeNull();
      host.replaceChildren();
      drawingBox.scrollTop = 0;
      drawingBox.scrollLeft = 0;
      restore?.();
      expect(drawingBox.scrollTop).toBe(0);

      // Keys on an input or Space on a button bubble to `drawingBox` but must not cancel waiting scroll restore.
      fireEvent.keyDown(input, { key: " " });
      fireEvent.keyDown(input, { key: "ArrowDown" });
      fireEvent.keyDown(btn, { key: " " });

      host.append(document.createElement("p"));
      await act(async () => {
        await Promise.resolve();
      });
      expect(drawingBox.scrollTop).toBe(85);
      expect(drawingBox.scrollLeft).toBe(24);

      // 2. Non-control ArrowRight on the box cancels a waiting scroll restore.
      drawingBox.scrollTop = 95;
      drawingBox.scrollLeft = 30;
      const restore2 = keeper.hold(host);
      host.replaceChildren();
      drawingBox.scrollTop = 0;
      drawingBox.scrollLeft = 0;
      restore2?.();
      fireEvent.keyDown(drawingBox, { key: "ArrowRight" });
      host.append(document.createElement("p"));
      await act(async () => {
        await Promise.resolve();
      });
      expect(drawingBox.scrollTop).toBe(0);
      expect(drawingBox.scrollLeft).toBe(0);

      // 3. stop() cancels a waiting restore cleanly.
      drawingBox.scrollTop = 60;
      const restore3 = keeper.hold(host);
      host.replaceChildren();
      drawingBox.scrollTop = 0;
      restore3?.();
      keeper.stop();
      host.append(document.createElement("p"));
      await act(async () => {
        await Promise.resolve();
      });
      expect(drawingBox.scrollTop).toBe(0);
    } finally {
      keeper.stop();
      drawingBox.remove();
    }
  });
});

describe("no agent puts the focus anywhere", () => {
  it.each([
    ["is gone", drawing(SEND)],
    ["is a button now", drawing({ ...SEND, id: "note" })],
    ["is another kind of field", drawing({ ...TICK, id: "note" })],
    [
      "writes to another place under the old id",
      drawing({ ...NOTE, label: "Amount", value: { "@path": "/draft/amount" } }),
    ],
    ["is under another id", drawing({ ...NOTE, id: "other" })],
  ])("gives it to the bar and to no button where the field %s", async (_, next) => {
    await open(drawing(NOTE));
    typeIn("four", 2);
    await draw(next);
    expect(bar()).toHaveFocus();
  });

  it("gives it to the bar where the drawing is refused or the panel is deleted", async () => {
    await open(drawing(NOTE));
    typeIn("four", 2);
    await draw([{ id: "root", component: "Image", url: "x" }]);
    expect(bar()).toHaveFocus();
    await draw(drawing(NOTE));
    expect(bar()).toHaveFocus();
    field().focus();
    await act(async () => store.agent.remove(ID));
    expect(bar()).toHaveFocus();
  });

  it("gives it to the bar where a button had it, whatever has its id now", async () => {
    await open(drawing(NOTE, SEND));
    screen.getByRole("button", { name: "Send" }).focus();
    await draw(drawing(NOTE, { ...SEND, label: "Send it all" }));
    expect(bar()).toHaveFocus();
  });

  it("gives it to nothing where the person was not in the drawing", async () => {
    await open(drawing(NOTE));
    await draw(drawing(NOTE, TICK));
    expect(document.body).toHaveFocus();
    const dismiss = screen.getByRole("button", { name: "Dismiss surface" });
    dismiss.focus();
    await draw(drawing(NOTE));
    expect(dismiss).toHaveFocus();
  });
});

describe("an input method that is open", () => {
  it("is not cut: the drawing waits until the word is over, and is then the last one sent", async () => {
    await open(drawing(NOTE), { count: "two" });
    const input = typeIn("か", 1);
    fireEvent.compositionStart(input);
    await draw(drawing(NOTE, TICK), { state: { count: "three" } });
    await draw(drawing(NOTE, PICK));
    expect(field()).toBe(input);
    expect(screen.queryByLabelText("Seen")).toBeNull();
    // WebKit says first that it is over and then writes the word.
    fireEvent.compositionEnd(input);
    fireEvent.change(input, { target: { value: "蚊" } });
    expect(field()).toBe(input);
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 5));
    });
    expect(field()).not.toBe(input);
    expect(field()).toHaveFocus();
    expect(field().value).toBe("蚊");
    expect(screen.getByLabelText("High")).toBeInTheDocument();
  });

  /** The person composes a word while the store's answers wait for `answers`; an agent redraws meanwhile. */
  async function composes(kept: Record<string, unknown>) {
    let answers = () => {};
    const gate = new Promise<void>((resolve) => {
      answers = resolve;
    });
    store = createMemoryA2uiTransport();
    const { call } = store.transport;
    vi.spyOn(store.transport, "call").mockImplementation((async (
      operation: never,
      input: never,
    ) => {
      if (operation === "a2ui.typed_get") await gate;
      return call(operation, input);
    }) as never);
    const parts = drawing(NOTE, PLACE);
    store.agent.upsert(ID, { components: parts });
    store.seedTyped(ID, kept);
    await shows();
    const input = typeIn("ka", 2);
    fireEvent.compositionStart(input);
    await draw(drawing(PLACE, NOTE, TICK));
    expect(field()).toBe(input);
    return { input, answers: () => act(async () => answers()) };
  }
  const over = () =>
    act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 5));
    });

  it("loses no word where the text kept from before comes while the drawing waits", async () => {
    const { input, answers } = await composes({ "/draft/place": "North hide" });
    await answers();
    expect(field()).toBe(input);
    expect(field("Place").value).toBe("North hide");
    fireEvent.change(input, { target: { value: "KAWA" } });
    fireEvent.compositionEnd(input);
    fireEvent.change(input, { target: { value: "川" } });
    await over();
    expect(screen.getByLabelText("Seen")).toBeInTheDocument();
    expect([field().value, field("Place").value]).toEqual(["川", "North hide"]);
    expect(field()).toHaveFocus();
    // Every word once, and none that stood there on the way.
    await act(async () => expect(await mirror.flushTyped(ID)).toBe(true));
    expect(store.peekTyped(ID)).toEqual({ "/draft/note": "川", "/draft/place": "North hide" });
    fireEvent.change(field(), { target: { value: "川を" } });
    await act(async () => void (await mirror.flushTyped(ID)));
    expect(store.peekTyped(ID)).toEqual({ "/draft/note": "川を", "/draft/place": "North hide" });
  });

  it.each([
    ["another person signs in", () => store.setOwner("somebody else")],
    ["keeper locks", () => store.setLocked(true)],
  ])("leaves no text on the screen where %s while the drawing waits", async (_, comes) => {
    const { input, answers } = await composes({});
    await answers();
    fireEvent.change(input, { target: { value: "a private word" } });
    comes();
    await act(async () => mirror.invalidateAccount());
    expect(field()).toBe(input);
    expect(input.value).toBe("");
    fireEvent.compositionEnd(input);
    await over();
    expect(field()).not.toBe(input);
    expect(field().value).toBe("");
    expect(store.peekTyped(ID, "somebody else")).toBeNull();
  });

  it("holds no redraw up once the person left the field, though nothing said that it is over", async () => {
    await open(drawing(NOTE));
    const input = typeIn("か", 1);
    fireEvent.compositionStart(input);
    await draw(drawing(NOTE, TICK));
    const dismiss = screen.getByRole("button", { name: "Dismiss surface" });
    act(() => dismiss.focus());
    await screen.findByLabelText("Seen");
    expect(dismiss).toHaveFocus();
  });

  it("goes with a panel its agent deletes", async () => {
    await open(drawing(NOTE));
    fireEvent.compositionStart(typeIn("か", 1));
    await act(async () => store.agent.remove(ID));
    expect(screen.queryByLabelText("Note")).toBeNull();
    expect(bar()).toHaveFocus();
  });
});
