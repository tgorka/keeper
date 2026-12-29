/**
 * A press on a file (D-111; E01-REQ-15 … E01-REQ-18): one opens the Inspector folded in every place
 * that lists files, a second one opens that same file whatever the Inspector put under it, the row
 * keeps the focus, a folder is only entered, and an edit under way is not lost. A thing in an
 * answer's table is pressed in `answer-table.test.tsx`.
 */
import {
  act,
  createEvent,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { useEffect, useLayoutEffect, useState } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { RIVER_DOMAIN, RIVER_DRIVES, RIVER_IDS, TEAM_DOMAIN } from "../../../dev/river-fixture";
import { growSearch } from "../../../dev/river-search-fixture";
import { riverTransport } from "../../../dev/river-transport";
import { driveKey } from "./atlas";
import { useFilePress } from "./file-press";
import { SEARCH_ANSWER, WATER_INSPECTOR } from "./pressed";
import { type PressedRowProps, usePressedRow } from "./pressed-row";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

const viewed = vi.fn();
const openLink = vi.fn();
const shell: JourneyShell = {
  openWindow: vi.fn(),
  openLink,
  LeafViewer: ({ node, onClose }) => {
    // Once for each file that is opened, not for each time it is drawn.
    useEffect(() => void viewed(node.title), [node.title]);
    return (
      <button type="button" onClick={onClose}>
        Close
      </button>
    );
  },
};

// Both come with a press (`pressed.test.tsx`): here they are there at once.
beforeAll(() => Promise.all([WATER_INSPECTOR.load(), SEARCH_ANSWER.load()]));
beforeEach(() => {
  viewed.mockReset();
  openLink.mockReset().mockResolvedValue(true);
});
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const { harborWalk, winterLight } = RIVER_IDS;
const panel = () => screen.queryByRole("complementary", { name: "Inspector" });
const inspected = () => panel()?.querySelector(".journey-water-title")?.textContent;
const row = (id: string, on = "") => {
  const el = document.querySelector<HTMLElement>(`${on} [data-row="${CSS.escape(id)}"]`);
  if (el === null) throw new Error(`no row ${id}`);
  return el;
};
const selected = () =>
  [...document.querySelectorAll<HTMLElement>('[data-row][aria-current="true"]')].map(
    (el) => el.dataset.row,
  );
const river = () => document.querySelector<HTMLElement>('[data-place="river"]')?.dataset.stone;

async function openedAt(node: string, given: JourneyShell | null = shell) {
  resetCoreClientForTest(createCoreClient(riverTransport({ domains: [...RIVER_DRIVES] })));
  growSearch();
  render(<RiverView shell={given ?? undefined} focus={{ ...RIVER_DOMAIN, node }} />);
  await waitFor(() => expect(document.querySelector(".journey-face [data-row]")).not.toBeNull());
}

const AT = { button: 0, clientX: 300, clientY: 400 };
/**
 * When the last press was made. A test says it, as a query for a role may take longer than a press: by
 * a clock far ahead of the page's, for which no press is made before the row came.
 */
let at = 1e9;
/**
 * A press as a browser sends it, the `detail`th in a row, 200 ms after the one before it when `soon`,
 * else long after.
 */
function press(on: Element, detail = 1, place = AT, soon = detail > 1) {
  at += soon ? 200 : 2_000;
  const send = (event: Event) => {
    Object.defineProperty(event, "timeStamp", { value: at });
    fireEvent(on, event);
  };
  send(createEvent.pointerDown(on, place));
  send(createEvent.mouseDown(on, { ...place, detail }));
  send(createEvent.mouseUp(on, { ...place, detail }));
  send(createEvent.click(on, { ...place, detail }));
  if (detail === 2) send(createEvent.dblClick(on, { ...place, detail }));
}

describe("one press (E01-REQ-15, E01-REQ-17)", () => {
  it("selects the file, opens its Inspector folded and keeps the focus on the row", async () => {
    await openedAt(RIVER_IDS.y2026);
    // As in a Mac's webview, no event here gives the button the focus.
    press(row(harborWalk));
    expect(selected()).toEqual([harborWalk]);
    expect(panel()).toHaveAttribute("data-expanded", "false");
    await waitFor(() => expect(inspected()).toBe("Harbor walk"));
    expect(row(harborWalk)).toHaveFocus();

    // Closed stays closed, whatever a key goes over or selects, until a file is pressed again.
    fireEvent.click(screen.getByRole("button", { name: "Close inspector" }));
    expect(panel()).toBeNull();
    await waitFor(() => expect(row(harborWalk)).toHaveFocus());
    fireEvent.keyDown(row(harborWalk), { key: "ArrowDown" });
    await waitFor(() => expect(row(winterLight)).toHaveFocus());
    fireEvent.keyDown(row(winterLight), { key: "Enter" });
    expect(selected()).toEqual([winterLight]);
    expect(panel()).toBeNull();
    press(row(harborWalk));
    press(screen.getByRole("button", { name: "Close inspector" }), 1, { ...AT, clientY: 700 });
    expect(panel()).toBeNull();
    press(row(harborWalk));
    expect(panel()).toHaveAttribute("data-expanded", "false");

    // One the person unfolded stays so, on the next file too.
    fireEvent.click(await screen.findByTestId("journey-inspector-toggle"));
    press(row(winterLight), 1, { ...AT, clientY: 440 });
    await waitFor(() => expect(inspected()).toBe("Winter light"));
    expect(panel()).toHaveAttribute("data-expanded", "true");
  });

  it("does so on a small stone, whose file a second press opens", async () => {
    await openedAt(RIVER_IDS.journal);
    const small = '[data-place="right"]';
    press(row(harborWalk, small));
    expect(selected()).toEqual([harborWalk]);
    expect(panel()).toHaveAttribute("data-expanded", "false");
    await waitFor(() => expect(inspected()).toBe("Harbor walk"));
    expect(row(harborWalk, small)).toHaveFocus();
    press(document.querySelector('[data-stone-button="n-2025"]') as Element, 2);
    await waitFor(() => expect(viewed.mock.calls).toEqual([["Harbor walk"]]));
    expect(river()).toBe(RIVER_IDS.journal);
  });

  it("does so in a search's answer, for a file that is not on the map too", async () => {
    const contract = `file ${driveKey(TEAM_DOMAIN)} e-marina-contract`;
    await openedAt(RIVER_IDS.notes);
    const bar = screen.getByRole("searchbox", { name: "Search every drive" });
    fireEvent.click(bar);
    fireEvent.change(bar, { target: { value: "what did we agree about the harbor berth" } });
    await waitFor(() => row("f-harbor-review"));
    press(row("f-harbor-review"));
    expect(selected()).toEqual(["f-harbor-review"]);
    expect(panel()).toHaveAttribute("data-expanded", "false");
    await waitFor(() => expect(inspected()).toBe("Harbor review"));
    expect(row("f-harbor-review")).toHaveFocus();

    press(row(contract), 1, { ...AT, clientY: 480 });
    expect(selected()).toEqual([contract]);
    expect(panel()).toHaveAttribute("data-expanded", "false");
    expect(inspected()).toBe("marina-contract.md");
    expect(row(contract)).toHaveFocus();
    expect(openLink).not.toHaveBeenCalled();
    // Its own Inspector has a button to open it where the row was: that is not pressed as well.
    const open = within(panel() as HTMLElement).getByRole("button", { name: "Open" });
    press(open, 2, { ...AT, clientY: 480 });
    expect(openLink).toHaveBeenCalledTimes(1);
    expect(selected()).toEqual([contract]);
  });
});

describe("a double press (E01-REQ-16)", () => {
  it("opens the file of the first press, whatever is under the second", async () => {
    await openedAt(RIVER_IDS.y2026);
    press(row(harborWalk));
    press(row(winterLight), 2);
    await waitFor(() => expect(viewed.mock.calls).toEqual([["Harbor walk"]]));
    expect(selected()).toEqual([harborWalk]);
    fireEvent.click(await screen.findByRole("button", { name: "Close" }));
    await waitFor(() => expect(row(harborWalk)).toHaveFocus());

    // The Inspector is under it, and the engine counts anew there: the time and the place tell.
    press(row(harborWalk));
    const close = screen.getByRole("button", { name: "Close inspector" });
    press(close, 1, { ...AT, clientX: 302 }, true);
    await waitFor(() => expect(viewed).toHaveBeenCalledTimes(2));
    // Under the file, where no role is seen.
    expect(document.querySelector(".journey-water-inspector")).not.toBeNull();
    expect(selected()).toEqual([harborWalk]);
  });

  it("opens it once where the row did not move, and by a double click alone", async () => {
    await openedAt(RIVER_IDS.y2026);
    press(row(harborWalk));
    press(row(harborWalk), 2);
    press(row(harborWalk), 3);
    await waitFor(() => expect(viewed).toHaveBeenCalled());
    await act(async () => {});
    expect(viewed.mock.calls).toEqual([["Harbor walk"]]);
    fireEvent.click(await screen.findByRole("button", { name: "Close" }));

    // As a test or an assistive tool sends it: no second click before it.
    fireEvent.click(row(winterLight));
    fireEvent.doubleClick(row(winterLight));
    await waitFor(() => expect(viewed.mock.calls).toEqual([["Harbor walk"], ["Winter light"]]));
  });

  it("does nothing where nothing opens files, and is no second one later or elsewhere", async () => {
    await openedAt(RIVER_IDS.y2026, null);
    press(row(harborWalk));
    press(row(winterLight), 2);
    expect(selected()).toEqual([harborWalk]);
    // Another place is another press, however soon it comes.
    press(row(winterLight), 1, { ...AT, clientY: 440 }, true);
    expect(selected()).toEqual([winterLight]);
    // And so is the same place once the time is over.
    press(row(harborWalk), 1, { ...AT, clientY: 440 });
    expect(selected()).toEqual([harborWalk]);
    expect(viewed).not.toHaveBeenCalled();
  });
});

describe("a folder (E01-REQ-18)", () => {
  it("is entered, and opens no Inspector, nor does what a second press finds there", async () => {
    await openedAt(RIVER_IDS.journal);
    press(row(RIVER_IDS.y2026));
    await waitFor(() => expect(river()).toBe(RIVER_IDS.y2026));
    expect(panel()).toBeNull();
    await waitFor(() => row(harborWalk, '[data-place="river"]'));
    press(row(harborWalk, '[data-place="river"]'), 2);
    expect(panel()).toBeNull();
  });
});

describe("an edit under way", () => {
  const status = () =>
    within(panel() as HTMLElement).getByRole("textbox", { name: "Status" }) as HTMLInputElement;
  const HELD = "Save or cancel your edit in the Inspector first.";

  it("is not lost by a press on another file, which says why and still opens by a second", async () => {
    await openedAt(RIVER_IDS.y2026);
    press(row(harborWalk));
    fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
    // Nothing was changed yet: it gives way.
    press(row(winterLight), 1, { ...AT, clientY: 440 });
    await waitFor(() => expect(inspected()).toBe("Winter light"));
    expect(screen.queryByText(HELD)).toBeNull();

    fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
    fireEvent.change(status(), { target: { value: "Reviewed" } });
    press(row(harborWalk));
    expect(screen.getByText(HELD)).toBeInTheDocument();
    expect(selected()).toEqual([winterLight]);
    expect(status()).toHaveValue("Reviewed");
    press(row(harborWalk), 2);
    await waitFor(() => expect(viewed.mock.calls).toEqual([["Harbor walk"]]));
    expect(selected()).toEqual([winterLight]);
    fireEvent.click(await screen.findByRole("button", { name: "Close" }));
    expect(status()).toHaveValue("Reviewed");

    // The very file that is edited may be pressed.
    press(row(winterLight), 1, { ...AT, clientY: 440 });
    expect(screen.queryByText(HELD)).toBeNull();
    expect(status()).toHaveValue("Reviewed");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    press(row(harborWalk), 1, { ...AT, clientY: 480 });
    await waitFor(() => expect(inspected()).toBe("Harbor walk"));
  });
});

describe("on a phone (E01-REQ-17)", () => {
  /** A map of 390 px whose shell is `tall`, its stone and its list as high as they stand there. */
  function phone(tall: number, stone: number, list: number) {
    const foot = 108;
    const boxes: [string, number, number][] = [
      [".journey-map-shell", 0, tall],
      [".journey-map", 0, tall],
      [".journey-stone-expanded", tall - foot - stone, stone],
      [".journey-face-scroller", tall - foot - list, list],
      ["[data-index]", tall - foot - 40, 40],
    ];
    const real = Element.prototype.getBoundingClientRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      const box = boxes.find(([selector]) => this.matches(selector));
      return box === undefined ? real.call(this) : new DOMRect(0, box[1], 390, box[2]);
    });
  }

  it("leaves the Inspector closed without room for both; the row's menu has it", async () => {
    await openedAt(RIVER_IDS.y2026);
    phone(667, 340, 170);
    press(row(harborWalk));
    expect(selected()).toEqual([harborWalk]);
    expect(row(harborWalk)).toHaveFocus();
    expect(panel()).toBeNull();
    fireEvent.contextMenu(row(harborWalk), { clientX: 9, clientY: 9 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Inspect" }));
    await waitFor(() => expect(inspected()).toBe("Harbor walk"));
    // It is there: the next file has it at once.
    press(row(winterLight), 1, { ...AT, clientY: 440 });
    await waitFor(() => expect(inspected()).toBe("Winter light"));
  });

  it("opens it where there is room", async () => {
    await openedAt(RIVER_IDS.y2026);
    phone(844, 455, 253);
    press(row(harborWalk));
    expect(panel()).toHaveAttribute("data-expanded", "false");
    expect(row(harborWalk)).toHaveFocus();
  });
});

describe("a small stone that the open Inspector leaves no place for", () => {
  const all = ["a", "b", "c", "d"];
  function Beside({ close, ...row }: PressedRowProps & { close(): void }) {
    usePressedRow(row, close);
    return null;
  }

  /** A bank of four stones: all of them, or two beside an open Inspector. */
  function Bank({ filtering = false }: { filtering?: boolean }) {
    const [open, setOpen] = useState(false);
    const [first, setFirst] = useState(0);
    // The map sees how tall the Inspector is once that stands.
    const [fewer, setFewer] = useState(false);
    useLayoutEffect(() => setFewer(open), [open]);
    const files = useFilePress({
      inspector: { current: null },
      inspecting: open,
      picked: null,
      open: () => setOpen(true),
      setRefusal: () => {},
    });
    return (
      <div {...files.handlers} data-testid="shell" data-open={open}>
        <nav className="journey-map journey-stones">
          {all.slice(fewer ? first : 0, fewer ? first + 2 : 4).map((id) => (
            <div key={id} data-place="right" data-stone={id}>
              <button
                type="button"
                data-row={`f-${id}`}
                data-row-of={id}
                onClick={() => files.press(`f-${id}`, () => {})}
              >
                {id}
              </button>
            </div>
          ))}
        </nav>
        {open && (
          <Beside
            pressed={files.pressed}
            bank={{
              bankCache: new Map(all.map((id, at) => [at, { node: { id } }])),
              // What a filter found is a bank of its own.
              setBankOffset: (at) => filtering || setFirst(Math.min(at, 2)),
            }}
            close={() => setOpen(false)}
          />
        )}
      </div>
    );
  }

  it("comes back to the bank, with the focus on its row", async () => {
    render(<Bank />);
    press(row("f-d"));
    expect(screen.getByTestId("shell")).toHaveAttribute("data-open", "true");
    await waitFor(() => expect(row("f-d")).toHaveFocus());
    expect(document.querySelectorAll("[data-stone]")).toHaveLength(2);
  });

  it("has the Inspector give way where a filter holds the bank", async () => {
    render(<Bank filtering />);
    press(row("f-d"));
    await waitFor(() => expect(row("f-d")).toHaveFocus());
    expect(screen.getByTestId("shell")).toHaveAttribute("data-open", "false");
  });
});
