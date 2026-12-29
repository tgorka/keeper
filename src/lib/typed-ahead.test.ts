/** Letters that come before the field they were typed for (`typed-ahead.ts`). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  awaitField,
  BUSY_MS,
  IN_TIME_MS,
  LATE_MS,
  LONGEST_MS,
  OPENS_MS,
  OVERTAKEN_MS,
  onceSure,
  STEP_MS,
  typedAhead,
} from "./typed-ahead";

/** What the map did, in its order. */
const did: string[] = [];
/** What everybody else on the page heard. */
const heard: string[] = [];
const isField = (target: EventTarget | null) => target instanceof HTMLInputElement;
/** The map's own handler: these keys are its, wherever the focus is but in a field. */
const map = (event: KeyboardEvent) => {
  if (isField(event.target) || event.ctrlKey) return;
  if (!["p", "i", "Escape", "Home"].includes(event.key)) return;
  event.preventDefault();
  onceSure(event, () => did.push(event.key));
};
const others = ({ key }: KeyboardEvent) => heard.push(key);
let field: HTMLInputElement;
let elsewhere: HTMLButtonElement;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance", "Date"] });
  const timers = performance.now.bind(performance);
  stood = 0;
  slept = 0;
  vi.spyOn(performance, "now").mockImplementation(() => timers() + stood);
  vi.spyOn(Date, "now").mockImplementation(() => 1_800_000_000_000 + timers() + stood + slept);
  field = document.createElement("input");
  elsewhere = document.createElement("button");
  document.body.append(field, elsewhere);
  did.length = 0;
  heard.length = 0;
  document.body.addEventListener("keydown", map);
  window.addEventListener("keydown", others);
});
afterEach(() => {
  typedAhead();
  document.body.removeEventListener("keydown", map);
  window.removeEventListener("keydown", others);
  document.body.replaceChildren();
  vi.useRealTimers();
});

let stood = 0;
/** The page stands still for `ms`, and the step it waits in ends then, late: right after the task, before anything the webview hands on. */
const busy = (ms: number) => {
  stood += ms - STEP_MS;
  vi.advanceTimersToNextTimer();
};
let slept = 0;
/** The machine sleeps for `ms`, or its clock is set: the page's own does not hear of it. */
const asleep = (ms: number) => {
  slept += ms;
};

let clock = 0;
/** An event that the hand made `ago` ms before the page hears it. */
const made = <T extends Event>(event: T, ago: number): T => {
  clock += 0.001;
  Object.defineProperty(event, "timeStamp", { value: performance.now() - ago + clock });
  return event;
};
const type = (
  key: string,
  ago = 0,
  how: KeyboardEventInit = {},
  on: Element = document.activeElement ?? document.body,
) => {
  const init = { key, code: key, bubbles: true, composed: true, cancelable: true, ...how };
  const event = made(new KeyboardEvent("keydown", init), ago);
  on.dispatchEvent(event);
  return event;
};
const press = (on: Element, ago = 0) =>
  on.dispatchEvent(made(new MouseEvent("pointerdown", { bubbles: true }), ago));
/** A press on `on`, as a browser does it: the focus first, and then the cursor where it was pressed. */
const pressInto = async (on: HTMLInputElement, at: number, ago = 0) => {
  press(on, ago);
  on.focus();
  await Promise.resolve();
  on.setSelectionRange(at, at);
};
const written = () => vi.advanceTimersByTime(0);

describe("nobody else's key", () => {
  it("is listened for while nothing waits", () => {
    const added = vi.spyOn(window, "addEventListener");
    type("Escape");
    type("x", 900);
    expect(added).not.toHaveBeenCalled();
    for (const [ago, free] of [
      [900, OVERTAKEN_MS],
      [0, IN_TIME_MS],
    ]) {
      added.mockClear();
      type("p", ago);
      expect(added.mock.calls.map(([name]) => name)).toEqual(["keydown", "pointerdown", "focusin"]);
      const gone = vi.spyOn(window, "removeEventListener").mockClear();
      vi.advanceTimersByTime(free);
      expect(gone.mock.calls.map(([name]) => name)).toEqual(["keydown", "pointerdown", "focusin"]);
    }
    vi.restoreAllMocks();
  });

  /** An HTML file keeper renders is a tree of its own: its field is seen from outside as the box around it. */
  const inAPage = () => {
    const box = document.createElement("div");
    document.body.append(box);
    const inner = document.createElement("input");
    box.attachShadow({ mode: "open" }).append(inner);
    inner.focus();
    return inner;
  };
  const inADialog = () => {
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    const yes = document.createElement("button");
    dialog.append(yes);
    document.body.append(dialog);
    yes.focus();
    return yes;
  };
  const nowhere = () => document.body;
  const KEYS: [string, () => Element, [string, KeyboardEventInit?][]][] = [
    ["letters in the page of an HTML file", inAPage, [["a"], ["b"], ["Backspace"]]],
    ["Enter and Space of a dialog", inADialog, [["Enter"], [" "], ["x"]]],
    ["a letter and then a chord of Keeperbook's", nowhere, [["l"], ["a", { ctrlKey: true }]]],
    ["a key of another view that is held", nowhere, [["="], ["=", { repeat: true }], ["="]]],
    ["a composed letter", nowhere, [["Dead"], ["Process", { isComposing: true }]]],
  ];
  it.each(KEYS)("late as it may be, is touched: %s", (_, where, keys) => {
    const on = where();
    for (const [key, how] of keys) {
      expect(type(key, 900, how, on).defaultPrevented).toBe(false);
    }
    expect(heard).toEqual(keys.map(([key]) => key));
  });

  it("is touched while a letter of the map's waits", () => {
    type("p", 900);
    expect(type("x", 900).defaultPrevented).toBe(false);
    expect(heard).toEqual(["p", "x"]);
  });
});

describe("a letter of the map's that comes late", () => {
  it("is written where the press before it set the cursor, before what is typed next", async () => {
    field.value = "abcd";
    type("p", 900);
    expect(did).toEqual([]);
    await pressInto(field, 2, 1_800);
    expect(field.value).toBe("abcd");
    const next: string[] = [];
    field.addEventListener("keydown", ({ key }) => next.push(`${key} after ${field.value}`));
    expect(type("r").defaultPrevented).toBe(false);
    expect(next).toEqual(["r after abpcd"]);
    vi.runAllTimers();
    expect(field.value).toBe("abpcd");
    expect(field.selectionStart).toBe(3);
    expect(did).toEqual([]);
  });

  it("does what it does where no press comes, a moment later and once", () => {
    type("p", 900);
    expect(did).toEqual([]);
    vi.advanceTimersByTime(OVERTAKEN_MS);
    expect(did).toEqual(["p"]);
    vi.runAllTimers();
    expect(did).toEqual(["p"]);
    // And nothing is pressed for it.
    expect(heard).toEqual(["p"]);
  });

  it("waits for what the press opens, and comes after it", () => {
    type("p", 900);
    press(elsewhere, 1_800);
    vi.advanceTimersByTime(OPENS_MS - 1);
    expect(did).toEqual([]);
    elsewhere.focus();
    vi.runAllTimers();
    expect(did).toEqual(["p"]);
  });

  it("comes before a press that was made after it", () => {
    type("p", 900);
    press(elsewhere, 100);
    expect(did).toEqual(["p"]);
  });

  it.each(["Escape", "Home"])("has its turn before %s, which is pressed after it", (key) => {
    type("p", 900);
    let before = "";
    const hear = () => {
      before = did.join("");
    };
    window.addEventListener("keydown", hear);
    type(key);
    window.removeEventListener("keydown", hear);
    expect(before).toMatch(/^p/);
    expect(did).toEqual(["p", key]);
  });

  it("waits together with the next late one, as long again, and each then sees what the one before it did", () => {
    type("p", 900);
    vi.advanceTimersByTime(OVERTAKEN_MS - 10);
    type("i", 800);
    vi.advanceTimersByTime(OVERTAKEN_MS - 10);
    expect(did).toEqual([]);
    vi.advanceTimersByTime(10);
    expect(did).toEqual(["p", "i"]);
  });

  it("may be one of several that overtook the press, some of which are no letters of the map's", async () => {
    type("p", 900);
    type("r", 800);
    type("i", 700);
    await pressInto(field, 0, 1_000);
    expect(type("x").defaultPrevented).toBe(false);
    expect(field.value).toBe("pri");
    expect(did).toEqual([]);
    // Whoever wanted them heard them all.
    expect(heard).toEqual(["p", "r", "i", "x"]);
  });

  const ALT_GR = { modifierAltGraph: true, ctrlKey: true, altKey: true };
  it.each<[string, string, () => void]>([
    ["comes in time", "pr", () => type("r", 50)],
    [
      "is written with Shift",
      "pR",
      () => {
        type("Shift", 700, { shiftKey: true });
        type("R", 600, { shiftKey: true });
      },
    ],
    [
      "is written with AltGr",
      "pó",
      () => {
        type("AltGraph", 700, ALT_GR);
        type("ó", 600, { modifierAltGraph: true });
      },
    ],
    [
      "comes after half a one that was not finished",
      "pr",
      () => {
        type("Dead", 700);
        type("r", 600);
      },
    ],
  ])("is kept while the next one %s, before the press and after it", async (_, word, next) => {
    type("p", 900);
    next();
    await pressInto(field, 0, 1_000);
    written();
    expect(field.value).toBe(word);

    field.value = "";
    elsewhere.focus();
    type("p", 900);
    press(field, 1_000);
    next();
    field.focus();
    written();
    expect(field.value).toBe(word);
    expect(did).toEqual([]);
  });

  it("is not joined by Space that presses the button it is on", () => {
    elsewhere.focus();
    type("p", 900);
    expect(type(" ", 800).defaultPrevented).toBe(false);
    expect(did).toEqual(["p"]);
    press(field, 1_000);
    field.focus();
    written();
    expect(field.value).toBe("");
  });

  it("does what it does where the press was made after it, and the next one is for what that opens", async () => {
    type("p", 900);
    type("i", 700);
    await pressInto(field, 0, 800);
    written();
    expect(did).toEqual(["p"]);
    expect(field.value).toBe("i");
  });

  it("leaves another's key to whoever took it, and one in a field to that field", async () => {
    const takes = (event: KeyboardEvent) => event.key === "w" && event.preventDefault();
    document.body.addEventListener("keydown", takes);
    type("p", 900);
    type("w", 800);
    type("r", 700);
    await pressInto(field, 0, 1_000);
    written();
    document.body.removeEventListener("keydown", takes);
    expect(field.value).toBe("pr");

    const other = document.createElement("input");
    document.body.append(other);
    elsewhere.focus();
    type("p", 900);
    type("r", 800, {}, other);
    expect(did).toEqual(["p"]);
    await pressInto(field, 2, 1_000);
    written();
    expect(field.value).toBe("pr");
  });

  it("is joined by those behind the press, which make the wait no shorter", async () => {
    type("p", 900);
    press(elsewhere, 1_800);
    vi.advanceTimersByTime(10);
    type("i", 700);
    vi.advanceTimersByTime(OPENS_MS - 20);
    expect(did).toEqual([]);
    field.focus();
    written();
    expect(field.value).toBe("pi");
    expect(did).toEqual([]);
  });

  it("is never one that is held down", () => {
    type("i", 900, { repeat: true });
    expect(did).toEqual(["i"]);
    type("p", 900);
    press(elsewhere, 1_800);
    type("i", 900, { repeat: true });
    expect(did).toEqual(["i", "p", "i"]);
  });

  it("is not written into a field that came by itself", () => {
    type("p", 900);
    field.focus();
    vi.runAllTimers();
    expect(field.value).toBe("");
    expect(did).toEqual(["p"]);
  });

  it("does nothing any more once something asks", () => {
    type("p", 900);
    press(elsewhere, 1_800);
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "alertdialog");
    document.body.append(dialog);
    vi.runAllTimers();
    expect(did).toEqual([]);
  });

  it("waits for its press by the time the page is free, and so for what that opens", () => {
    type("p", 900);
    // One long task after the other, each with a step.
    for (let task = 0; task < 12; task += 1) busy(300);
    vi.advanceTimersByTime(OVERTAKEN_MS - STEP_MS);
    expect(did).toEqual([]);
    press(elsewhere, 6_000);
    for (let task = 0; task < 17; task += 1) busy(200);
    vi.advanceTimersByTime(OPENS_MS - STEP_MS);
    field.focus();
    written();
    expect(field.value).toBe("p");
    expect(did).toEqual([]);
  });

  describe.each([
    ["the press", OVERTAKEN_MS, () => {}],
    ["what the press opens", OPENS_MS, () => press(elsewhere, 2_000)],
  ])("waiting for %s", (_, free, come) => {
    beforeEach(() => {
      type("p", 900);
      come();
    });

    it("has a page that only stutters for a free one", () => {
      for (let step = 1; step < free / STEP_MS; step += 1) busy(BUSY_MS);
      expect(did).toEqual([]);
      busy(BUSY_MS);
      expect(did).toEqual(["p"]);
    });

    it("counts no step in which the page was busy a little longer", () => {
      for (let step = 0; step < (free / STEP_MS) * 2; step += 1) busy(BUSY_MS + 1);
      expect(did).toEqual([]);
    });

    it("adds up the free time before a long task and after it", () => {
      vi.advanceTimersByTime(free - STEP_MS);
      busy(2_000);
      expect(did).toEqual([]);
      vi.advanceTimersByTime(STEP_MS - 1);
      expect(did).toEqual([]);
      vi.advanceTimersByTime(1);
      expect(did).toEqual(["p"]);
    });

    it("ends by the clock where the page is never free, or its timers run once a second", () => {
      for (let second = 0; second < LONGEST_MS / 1_000; second += 1) busy(1_000);
      expect(did).toEqual([]);
      busy(1_000);
      expect(did).toEqual(["p"]);
    });

    it.each<[string, () => void]>([
      ["the machine slept meanwhile", () => asleep(3_600_000)],
      ["the clock was set back", () => asleep(-3_600_000)],
      ["the page's timers run once a minute", () => busy(60_000)],
      ["nobody sees the page", () => vi.spyOn(document, "hidden", "get").mockReturnValue(true)],
    ])("forgets it where %s", (_, happens) => {
      happens();
      vi.advanceTimersByTime(free);
      expect(did).toEqual([]);
      vi.restoreAllMocks();
      // The next one is the map's again.
      type("i");
      vi.advanceTimersByTime(IN_TIME_MS);
      expect(did).toEqual(["i"]);
    });
  });

  it("is forgotten also where another key comes before its time is up", () => {
    type("p", 900);
    asleep(3_600_000);
    type("Escape");
    expect(did).toEqual(["Escape"]);
  });

  it("waits no longer in all, though its press comes in between, and another letter", () => {
    type("p", 900);
    for (let task = 0; task < 4; task += 1) busy(1_000);
    type("i", 900);
    press(elsewhere, 6_000);
    for (let task = 0; task < 4; task += 1) busy(1_000);
    expect(did).toEqual([]);
    busy(1_000);
    expect(did).toEqual(["p", "i"]);
    did.length = 0;
    type("p", 900);
    for (let task = 0; task < 7; task += 1) busy(1_000);
    type("i", 900);
    busy(1_000);
    expect(did).toEqual([]);
    busy(1_000);
    expect(did).toEqual(["p", "i"]);
  });

  it.each([LATE_MS + 1, 63, 78, 100])("is one that comes after %i ms", async (ago) => {
    type("p", ago);
    expect(did).toEqual([]);
    await pressInto(field, 0, ago + 100);
    written();
    expect(field.value).toBe("p");
  });

  it.each([
    ["in time", LATE_MS - 1],
    ["by another clock", 1_000_000],
  ])("is none that comes %s, and waits so much less", (_, ago) => {
    type("p", ago);
    vi.advanceTimersByTime(IN_TIME_MS - 1);
    expect(did).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(did).toEqual(["p"]);
  });
});

describe("a letter of the map's that comes in time", () => {
  it("has done its work within a tenth of a second on a page at rest, also where another is struck with it", () => {
    type("p");
    // Its press may be on its way in the first free step.
    vi.advanceTimersByTime(STEP_MS);
    expect(did).toEqual([]);
    vi.advanceTimersByTime(99 - STEP_MS);
    expect(did).toEqual(["p"]);
    type("p");
    vi.advanceTimersByTime(IN_TIME_MS - 10);
    type("i");
    vi.advanceTimersByTime(IN_TIME_MS - 1);
    expect(did).toEqual(["p"]);
    vi.advanceTimersByTime(1);
    expect(did).toEqual(["p", "p", "i"]);
  });

  it.each<[string, string, KeyboardEventInit]>([
    ["a dead key", "Dead", {}],
    ["AltGraph", "AltGraph", { modifierAltGraph: true, ctrlKey: true, altKey: true }],
    ["Process", "Process", {}],
    ["a composing key", "a", { isComposing: true }],
  ])("waits again when %s comes after it, so it does not fire mid-diacritic", async (_, key, how) => {
    type("p");
    vi.advanceTimersByTime(IN_TIME_MS - 10);
    type(key, 0, how);
    vi.advanceTimersByTime(IN_TIME_MS - 1);
    expect(did).toEqual([]);
    // Holding a modifier down does not keep pushing the wait out.
    type(key, 0, { ...how, repeat: true });
    vi.advanceTimersByTime(1);
    expect(did).toEqual(["p"]);
    did.length = 0;

    type("p");
    vi.advanceTimersByTime(IN_TIME_MS - 10);
    type(key, 0, how);
    vi.advanceTimersByTime(IN_TIME_MS - 10);
    type("ó", 0, { modifierAltGraph: true });
    await pressInto(field, 0, 200);
    written();
    expect(field.value).toBe("pó");
    expect(did).toEqual([]);
  });

  it.each([
    2, 15, 38,
  ])("is the field's where it overtook its press and is %i ms old", async (ago) => {
    type("p", ago);
    // What stood before the press in the webview's line keeps the page busy once more.
    busy(300);
    busy(900);
    expect(did).toEqual([]);
    await pressInto(field, 0, 1_400);
    written();
    expect(field.value).toBe("p");
    expect(did).toEqual([]);
  });

  it.each([
    ["after", 0, 900],
    ["before", 900, 0],
  ])("waits with a late one that came %s it as long as that", (_, first, second) => {
    type("p", first);
    type("i", second);
    vi.advanceTimersByTime(OVERTAKEN_MS - 1);
    expect(did).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(did).toEqual(["p", "i"]);
  });

  const asked = (key: string, how: KeyboardEventInit) =>
    onceSure(made(new KeyboardEvent("keydown", { key, ...how }), 0), () => did.push(key));

  it.each<[string, string, KeyboardEventInit]>([
    ["an arrow", "ArrowDown", {}],
    ["Enter", "Enter", {}],
    ["Escape", "Escape", {}],
    ["Home", "Home", {}],
    ["a flag's chord", "1", { altKey: true }],
    ["another chord", "p", { ctrlKey: true }],
    ["one that is held down", "p", { repeat: true }],
  ])("is not %s, which acts at once", (_, key, how) => {
    asked(key, how);
    expect(did).toEqual([key]);
  });

  it.each<[string, string, KeyboardEventInit]>([
    ["with Caps Lock", "P", {}],
    ["for a step back", "[", {}],
    ["with a Mac's Option, for a flag", "¡", { altKey: true, code: "Digit1" }],
  ])("may be one that is written %s", (_, key, how) => {
    asked(key, how);
    expect(did).toEqual([]);
    vi.advanceTimersByTime(IN_TIME_MS);
    expect(did).toEqual([key]);
  });
});

describe("a field that is on its way", () => {
  it("gets what is typed meanwhile, in its order and over what is chosen in it, and no key is the map's", () => {
    field.value = "before";
    awaitField();
    for (const key of ["p", "r", "x", "Backspace", "o", " ", "ż", "ArrowDown", "Home"]) {
      expect(type(key, 0, key === "ż" ? { altKey: true } : {}).defaultPrevented).toBe(true);
    }
    expect(did).toEqual([]);
    expect(heard).toEqual([]);
    const input = vi.fn();
    field.addEventListener("input", input);
    field.focus();
    field.select();
    written();
    expect(field.value).toBe("pro ż");
    expect(input).toHaveBeenCalledOnce();
    expect(field.selectionStart).toBe(5);
    type("b");
    expect(heard).toEqual(["b"]);
  });

  it("hears Enter once the words are in it, and that it was let go", () => {
    awaitField();
    type("a");
    type("Enter");
    const said: string[] = [];
    for (const name of ["keydown", "keyup"] as const)
      field.addEventListener(name, ({ code }) => said.push(`${name} ${code} ${field.value}`));
    field.focus();
    written();
    expect(said).toEqual(["keydown Enter a", "keyup Enter a"]);
  });

  it("does not press again what was held down to ask for it, and writes a letter of two halves", () => {
    awaitField();
    expect(type("Enter", 0, { repeat: true }).defaultPrevented).toBe(true);
    type("😀");
    const keys = vi.fn();
    field.addEventListener("keydown", keys);
    field.focus();
    written();
    expect(field.value).toBe("😀");
    expect(keys).not.toHaveBeenCalled();
  });

  it.each(["email", "number", "date"])("may be one for a %s, which tells no cursor", (kind) => {
    field.type = kind;
    const insert = vi.fn(() => true);
    Object.assign(document, { execCommand: insert });
    awaitField();
    type("7");
    field.focus();
    expect(written).not.toThrow();
    expect(insert).toHaveBeenCalledExactlyOnceWith("insertText", false, "7");
    Reflect.deleteProperty(document, "execCommand");
  });

  it.each<[string, (over: () => void) => void]>([
    ["Escape", () => type("Escape")],
    ["a chord", () => type("k", 0, { altKey: true })],
    ["another press", () => press(elsewhere)],
    ["its own failure", (over) => over()],
    ["time", () => vi.advanceTimersByTime(20_000)],
  ])("is waited for no longer after %s, and the keys are the map's again", (_, stop) => {
    const over = awaitField();
    type("p");
    stop(over);
    did.length = 0;
    type("p");
    vi.advanceTimersByTime(IN_TIME_MS);
    expect(did).toEqual(["p"]);
    field.focus();
    written();
    expect(field.value).toBe("");
  });

  it("is waited for still while only Alt or Ctrl goes down, and Tab goes on", () => {
    awaitField();
    for (const key of ["Alt", "Control", "Shift", "Tab"]) {
      expect(type(key, 0, { altKey: key === "Alt" }).defaultPrevented).toBe(false);
    }
    expect(type("p").defaultPrevented).toBe(true);
  });

  it("takes no key from a dialog that stands, nor from a field in the page of an HTML file", () => {
    awaitField();
    const box = document.createElement("div");
    const inner = document.createElement("input");
    document.body.append(box);
    box.attachShadow({ mode: "open" }).append(inner);
    expect(type("a", 0, {}, inner).defaultPrevented).toBe(false);
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "alertdialog");
    document.body.append(dialog);
    for (const key of ["Enter", " ", "a"]) expect(type(key).defaultPrevented).toBe(false);
    dialog.remove();
    expect(type("a").defaultPrevented).toBe(true);
  });

  it("takes in the letters that had overtaken the press which asks for it", () => {
    type("p", 900);
    type("a", 850);
    press(elsewhere, 1_800);
    awaitField();
    vi.advanceTimersByTime(1_000);
    type("l");
    field.focus();
    written();
    expect(field.value).toBe("pal");
    expect(did).toEqual([]);
  });

  it("is the next one to have the focus, also where another had it a moment before", () => {
    const before = document.createElement("input");
    document.body.append(before);
    type("p", 900);
    press(elsewhere, 1_800);
    before.focus();
    awaitField();
    written();
    type("l", 0, {}, document.body);
    field.focus();
    written();
    expect(before.value).toBe("");
    expect(field.value).toBe("pl");
  });

  it("gets a letter that the map heard first, once", () => {
    const first = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      onceSure(event, () => did.push(event.key));
    };
    window.addEventListener("keydown", first, true);
    awaitField();
    type("p");
    type("Home");
    type("p", 0, { repeat: true });
    window.removeEventListener("keydown", first, true);
    type("l");
    field.focus();
    written();
    expect(field.value).toBe("pl");
    expect(did).toEqual([]);
  });

  it("gives a list its keys, one by one", () => {
    awaitField();
    for (const key of ["f", "i", "Enter"]) type(key);
    expect(typedAhead()).toEqual(["f", "i", "Enter"]);
    expect(typedAhead()).toEqual([]);
    type("p");
    vi.advanceTimersByTime(IN_TIME_MS);
    expect(did).toEqual(["p"]);
  });
});
