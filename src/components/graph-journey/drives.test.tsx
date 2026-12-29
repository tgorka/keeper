/**
 * The River view over several drives: one root, one stone for folders of one name, each thing marked
 * with its drives, and a choice of drive wherever something is written. The drives' own pictures are
 * read from a `settings` folder of theirs, and nothing but a picture is taken from it.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphEditInput, ViewNode } from "@/lib/core/gen/operations";
import { openedLinkStore } from "@/lib/links/open-link";
import { keepQuiet } from "@/lib/quiet";
import { ripe } from "@/test/ripe";
import {
  HOME_DOMAIN,
  HOME_IDS,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  riverFrame,
  shapeRiver,
  TEAM_DOMAIN,
  TEAM_IDS,
} from "../../../dev/river-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import {
  type DrivePictures,
  MOST_CHARACTERS,
  pictureOf,
  resetDriveIconsForTest,
} from "./drive-icons";
import { driveLetters } from "./drive-marks";
import { FACE_FILTER, RIVER_MENU } from "./pressed";
import RiverView, { resetFollowedLinksForTest } from "./river-view";
import type { JourneyShell } from "./shell-port";
import { FIRST_WAIT_MS } from "./use-river";

const PICTURE = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"/>';

// A menu comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => Promise.all([RIVER_MENU.load(), FACE_FILTER.load()]));

function rig(options: RiverTransportOptions = {}): RiverTransport {
  const transport = riverTransport({ domains: RIVER_DRIVES, ...options });
  resetCoreClientForTest(createCoreClient(transport));
  return transport;
}

const current = () => document.querySelector<HTMLElement>('[data-place="river"]') as HTMLElement;
const title = () => current().querySelector("h3")?.textContent ?? "";
/** The stones on the right bank, each with the drives it is marked with. */
const bank = () =>
  [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].map((stone) => [
    stone.querySelector(".journey-title-text")?.textContent,
    [...stone.querySelectorAll<HTMLElement>(".journey-title [data-drive]")].map(
      (mark) => mark.dataset.drive,
    ),
  ]);
const toggle = (drive: string) =>
  within(screen.getByRole("group", { name: "Drives" })).getByRole("button", { name: drive });
const entry = (name: RegExp) => {
  fireEvent.click(screen.getByRole("button", { name: "Options" }));
  return screen.getByRole("menuitemcheckbox", { name });
};
const edits = (t: RiverTransport) =>
  t.calls.filter((c) => c.operation === "graph.edit").map((c) => c.input as GraphEditInput);

async function opened(shell?: JourneyShell) {
  render(<RiverView shell={shell} />);
  await screen.findByRole("list", { name: "All drives entries" });
}

async function enter(name: string) {
  const stone = [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].find(
    (el) => el.querySelector(".journey-title-text")?.textContent === name,
  );
  fireEvent.click(stone?.querySelector("[data-stone-button]") as HTMLElement);
  await screen.findByRole("list", { name: `${name} entries` });
}

beforeEach(() => resetDriveIconsForTest());
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  openedLinkStore.setState({ latest: null, count: 0, held: null });
  resetFollowedLinksForTest();
});

describe("one map of every drive", () => {
  it("opens at one root with every drive's folders, marked with the drives they are in", async () => {
    const t = rig();
    await opened();
    expect(title()).toBe("All drives");
    expect(screen.queryByRole("combobox", { name: "Drive" })).toBeNull();
    expect(bank()).toEqual([
      ["Notes", ["tgdrive"]],
      ["Session records", ["tgdrive", "neuradrive"]],
      ["Inbox", ["tgdrive"]],
      ["Agents", ["tgdrive", "neuradrive"]],
    ]);
    const list = screen.getByRole("list", { name: "All drives entries" });
    const settings = within(list).getByRole("link", { name: /^settings/ });
    expect(settings).toHaveAccessibleName("settings, Only in the graph, in neuradrive, makidrive");
    // No drive is a folder in it.
    expect(within(list).queryByRole("link", { name: /^(neuradrive|makidrive)/ })).toBeNull();
    // Each drive is watched for changes.
    expect(t.watching()).toBe(3);
  });

  it("walks into a merged stone and back, one breadcrumb all the way", async () => {
    rig();
    await opened();
    await enter("Agents");
    expect(bank()).toContainEqual(["Workflows", ["tgdrive", "neuradrive"]]);
    const crumbs = screen.getByRole("navigation", { name: "Breadcrumb" });
    expect(
      within(crumbs)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["All drives", "Agents"]);
    fireEvent.click(within(crumbs).getByRole("button", { name: "All drives" }));
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("draws one module of two drives as one stone, above a module of a higher number", async () => {
    rig();
    shapeRiver();
    await opened();
    const both = ["tgdrive", "neuradrive"];
    expect(bank()).toEqual([
      ["inbox", both],
      ["calendar", ["tgdrive"]],
      ["tasks", ["tgdrive"]],
      // Called "Handbook" in the second drive.
      ["wiki", both],
    ]);
    const listed = (stone: string) =>
      [
        ...screen
          .getByRole("list", { name: `${stone} entries` })
          .querySelectorAll(".journey-face-name"),
      ].map((name) => name.textContent);
    // Without a word of the title it has in the other drive.
    const shown = listed("All drives");
    expect(shown.slice(0, 5)).toEqual(["inbox", "calendar", "tasks", "wiki", "media"]);
    expect(shown).not.toContain("Handbook");
    await enter("wiki");
    // Priority first, then default `updated` (missing timestamps tie-break by title).
    await waitFor(() =>
      expect(listed("wiki")).toEqual(["Start here", "Harbor notes", "journal", "product", "study"]),
    );
  });

  // BUG-03, BUG-06 (bug 4.6): the frame of a merged stone does not say which note was asked for.
  it("selects the note a link opens in a merged stone, and no row for the drive's folder", async () => {
    rig({
      answer: (operation) =>
        operation === "link.resolve"
          ? {
              kind: "node",
              server: TEAM_DOMAIN.server,
              domain: TEAM_DOMAIN.domain,
              node: TEAM_IDS.standup,
            }
          : undefined,
    });
    await opened();
    const open = (node: string) =>
      act(() =>
        openedLinkStore.getState().keep({
          kind: "view",
          view: "journey",
          focus: {
            kind: "node",
            server: TEAM_DOMAIN.server,
            domain: TEAM_DOMAIN.domain,
            node,
          },
        }),
      );
    const marked = () =>
      [...current().querySelectorAll<HTMLElement>('[data-row][aria-current="true"]')].map(
        (row) => row.dataset.row,
      );
    open(TEAM_IDS.standup);
    await waitFor(() => expect(marked()).toEqual([TEAM_IDS.standup]));
    expect(title()).toBe("Session records, Only in the graph");
    // Its node is known too, so the breadcrumb ends with it.
    const crumbs = screen.getByRole("navigation", { name: "Breadcrumb" });
    await within(crumbs).findByText("Standup");
    open(TEAM_IDS.folder);
    await screen.findByRole("list", { name: "All drives entries" });
    expect(marked()).toEqual([]);
  });

  it("follows a change in any of the drives", async () => {
    const t = rig();
    await opened();
    const before = t.calls.length;
    act(() => t.emit([TEAM_IDS.wiki]));
    await waitFor(() =>
      expect(
        t.calls
          .slice(before)
          .some(
            ({ input }) =>
              (input as { target?: { domain: string } }).target?.domain === TEAM_DOMAIN.domain,
          ),
      ).toBe(true),
    );
    expect(title()).toBe("All drives");
  });

  it("stands on the drives that are here, and takes one in when its graph comes", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let here = false;
    rig({
      answer: (_operation, input) => {
        const target = (input as { target?: { domain: string } } | null)?.target;
        if (here || target?.domain !== TEAM_DOMAIN.domain) return undefined;
        throw { code: "UNAVAILABLE", reason: "graph_unavailable", message: "no", retryable: true };
      },
    });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await opened();
      expect(toggle("neuradrive")).toBeDisabled();
      expect(toggle("neuradrive")).toHaveAttribute("title", "neuradrive is not on this device");
      expect(bank()[1]).toEqual(["Session records", ["tgdrive"]]);
      here = true;
      await act(async () => {
        await vi.advanceTimersByTimeAsync(FIRST_WAIT_MS);
      });
      await waitFor(() => expect(toggle("neuradrive")).toBeEnabled());
      expect(bank()[1]).toEqual(["Session records", ["tgdrive", "neuradrive"]]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps what changed in one drive while it is quiet, though another is asked again meanwhile", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const transport = rig({
      answer: (_, input) => {
        const { target } = input as { target?: { domain: string } };
        if (target?.domain !== TEAM_DOMAIN.domain) return undefined;
        throw { code: "UNAVAILABLE", reason: "graph_unavailable", message: "", retryable: true };
      },
    });
    const read = () =>
      transport.calls.filter(
        ({ operation, input }) =>
          operation === "graph.river" &&
          (input as { target?: { domain: string } }).target?.domain === "tgdrive",
      ).length;
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const over = keepQuiet();
    try {
      await opened();
      await waitFor(() => expect(transport.watching()).toBeGreaterThan(0));
      const watches = () =>
        transport.calls.filter(({ operation }) => operation === "graph.watch").length;
      const first = watches();
      act(() => transport.emit([RIVER_IDS.notes], true));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(FIRST_WAIT_MS);
      });
      await waitFor(() => expect(watches()).toBeGreaterThan(first));
      const before = read();
      act(over);
      await waitFor(() => expect(read()).toBeGreaterThan(before));
    } finally {
      over();
      vi.useRealTimers();
    }
  });

  it("goes on with a step on its way when it asks a missing drive again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let holds = 1;
    rig({
      answer: (operation, input) => {
        const asked = input as { target?: { domain: string }; focus?: string; budget?: number };
        if (asked.target?.domain === TEAM_DOMAIN.domain) {
          throw { code: "UNAVAILABLE", reason: "graph_unavailable", message: "", retryable: true };
        }
        // The travel's own first read never answers; the stone was read with the root.
        const travel = operation === "graph.river" && asked.budget === 9;
        if (!travel || asked.focus !== RIVER_IDS.agents || holds === 0) return undefined;
        holds -= 1;
        return new Promise(() => {});
      },
    });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await opened();
      const agents = document.querySelector(`[data-stone-button="${RIVER_IDS.agents}"]`);
      fireEvent.click(agents as HTMLElement);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(FIRST_WAIT_MS);
      });
      await waitFor(() => expect(title()).toMatch(/^Agents/));
    } finally {
      vi.useRealTimers();
    }
  });

  it("says which drive could not be read, beside what the others hold", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let broken = false;
    rig({
      answer: (operation, input) => {
        const { target } = input as { target?: { domain: string } };
        if (!broken || operation !== "graph.find" || target?.domain !== TEAM_DOMAIN.domain) return;
        throw { code: "UNAVAILABLE", reason: "storage", message: "no", retryable: true };
      },
    });
    await opened();
    broken = true;
    fireEvent.click(screen.getByRole("button", { name: "Filter in All drives" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter All drives" }), {
      target: { value: "card" },
    });
    const notice = await screen.findByText("keeper could not read neuradrive here.");
    expect(screen.getAllByRole("link", { name: /card/ })).toHaveLength(1);
    broken = false;
    fireEvent.click(
      within(notice.closest('[role="alert"]') as HTMLElement).getByRole("button", {
        name: "Retry",
      }),
    );
    await waitFor(() => expect(screen.getAllByRole("link", { name: /card/ })).toHaveLength(2));
    expect(screen.queryByText("keeper could not read neuradrive here.")).toBeNull();
  });

  it("scrolls the right bank whole while a drive's other rows move its revision", async () => {
    let moves = 0;
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.river") return undefined;
        moves += 1;
        return { ...riverFrame(input as never), revision: String(moves) };
      },
    });
    await opened();
    for (let i = 1; i <= 4; i += 1) {
      fireEvent.wheel(document.querySelector('[data-place="right"]') as HTMLElement, {
        deltaY: 40,
      });
      await screen.findByText(new RegExp(`^${i + 1}–${i + 4} of 14`));
      await waitFor(() => expect(bank()).toHaveLength(4));
    }
  });

  it("leaves the arrow keys to the map: on Options they walk nowhere", async () => {
    rig();
    await opened();
    await enter("Notes");
    const options = screen.getByRole("button", { name: "Options" });
    options.focus();
    fireEvent.keyDown(options, { key: "ArrowLeft" });
    await act(async () => {});
    expect(title()).toMatch(/^Notes/);
  });

  it("starts a detached window at a node's whole stone", async () => {
    rig();
    render(<RiverView detached focus={{ ...HOME_DOMAIN, node: HOME_IDS.settings }} />);
    const list = await screen.findByRole("list", { name: "settings entries" });
    expect(within(list).getByRole("link", { name: /^card\.toml/ })).toBeInTheDocument();
    expect(within(list).getByRole("link", { name: /^makidrive-card\.toml/ })).toBeInTheDocument();
  });

  it("has no moderate, serious or critical accessibility violation", async () => {
    rig();
    await opened();
    fireEvent.click(screen.getByRole("button", { name: "Filter in All drives" }));
    const result = await axe.run(screen.getByRole("region", { name: "River" }), {
      resultTypes: ["violations"],
    });
    expect(
      result.violations.filter((v) => v.impact !== "minor").map((v) => [v.id, v.nodes[0]?.html]),
    ).toEqual([]);
  });
});

describe("a drive taken off the map", () => {
  it("leaves with its folders and files, from the stone or from Options, and comes back", async () => {
    rig();
    await opened();
    expect(toggle("tgdrive")).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(toggle("tgdrive"));
    await waitFor(() => expect(toggle("tgdrive")).toHaveAttribute("aria-pressed", "false"));
    expect(bank()).toEqual([
      ["Session records", ["neuradrive"]],
      ["Company wiki", ["neuradrive"]],
      ["agents", ["neuradrive"]],
      ["settings", ["neuradrive", "makidrive"]],
    ]);
    fireEvent.click(entry(/^neuradrive/));
    await waitFor(() => expect(bank()).toEqual([["settings", ["makidrive"]]]));
    // The last one stays.
    expect(toggle("makidrive")).toBeDisabled();
    expect(entry(/^makidrive/)).toBeDisabled();
    fireEvent.keyDown(window, { key: "Escape" });
    // Clearing a search leaves the drives as they were put.
    fireEvent.click(screen.getByRole("button", { name: "Filter in All drives" }));
    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(bank()).toEqual([["settings", ["makidrive"]]]);
    fireEvent.click(toggle("tgdrive"));
    await waitFor(() => expect(bank()[0]).toEqual(["Notes", ["tgdrive"]]));
  });

  it("counts two quick presses as two, and leaves a travel on its way", async () => {
    let slow = false;
    rig({
      answer: (operation, input) =>
        slow && operation === "graph.river"
          ? new Promise((resolve) => setTimeout(() => resolve(riverFrame(input as never)), 30))
          : undefined,
    });
    await opened();
    slow = true;
    fireEvent.click(toggle("tgdrive"));
    fireEvent.click(toggle("neuradrive"));
    // A third at once would leave nothing: it is not taken.
    fireEvent.click(toggle("makidrive"));
    await waitFor(() => expect(bank()).toEqual([["settings", ["makidrive"]]]));
    expect(toggle("tgdrive")).toHaveAttribute("aria-pressed", "false");
  });

  it("goes up when the part of a stone still on the map is deleted", async () => {
    rig({
      answer: (operation) =>
        operation === "graph.edit" ? { ok: true, kept: true, created_node: null } : undefined,
    });
    await opened();
    fireEvent.click(toggle("tgdrive"));
    await waitFor(() => expect(bank()[2]).toEqual(["agents", ["neuradrive"]]));
    await enter("agents");
    fireEvent.contextMenu(current(), { clientX: 200, clientY: 200 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete…" }));
    const dialog = await screen.findByRole("dialog");
    const confirm = await within(dialog).findByRole("button", { name: "Delete" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await ripe();
    fireEvent.click(confirm);
    await waitFor(() => expect(title()).toBe("All drives"));
  });

  it("is left out of the stone's filter too", async () => {
    rig();
    await opened();
    fireEvent.click(screen.getByRole("button", { name: "Filter in All drives" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter All drives" }), {
      target: { value: "card" },
    });
    const found = await screen.findByRole("list", { name: "All drives filter results" });
    expect(within(found).getAllByRole("link")).toHaveLength(2);
    fireEvent.click(toggle("neuradrive"));
    await waitFor(() =>
      expect(
        within(screen.getByRole("list", { name: "All drives filter results" })).getAllByRole(
          "link",
        ),
      ).toHaveLength(1),
    );
    expect(screen.getByRole("link", { name: /^makidrive-card/ })).toBeInTheDocument();
  });
});

describe("something new in a stone of several drives", () => {
  const kept = (operation: string) =>
    operation === "graph.edit" ? { ok: true, kept: true, created_node: "n-new" } : undefined;

  it("asks which drive, keeps the name typed, and writes to that one's folder", async () => {
    const t = rig({ answer: kept });
    await opened();
    await enter("Agents");
    fireEvent.click(screen.getByRole("button", { name: "New folder in Agents" }));
    const dialog = await screen.findByRole("dialog", { name: "New folder in Agents" });
    const choice = within(dialog).getByRole("group", { name: "Drive" });
    expect(within(choice).getAllByRole("radio")).toHaveLength(2);
    expect(within(choice).getByRole("radio", { name: "tgdrive" })).toBeChecked();
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Folder name" }), {
      target: { value: "Plans" },
    });
    fireEvent.click(within(choice).getByRole("radio", { name: "neuradrive" }));
    expect(within(dialog).getByRole("textbox", { name: "Folder name" })).toHaveValue("Plans");
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(edits(t)).toHaveLength(1));
    expect(edits(t)[0]).toMatchObject({
      target: { domain: TEAM_DOMAIN.domain },
      edit: { kind: "connect", node_id: TEAM_IDS.agents, target: { title: "Plans" } },
    });
  });

  it("goes to the drive's own folder at the root", async () => {
    const t = rig({ answer: kept });
    await opened();
    fireEvent.click(screen.getByRole("button", { name: "New file in All drives" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("radio", { name: "makidrive" }));
    fireEvent.change(within(dialog).getByRole("textbox"), { target: { value: "Plan" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create" }));
    await waitFor(() => expect(edits(t)).toHaveLength(1));
    expect(edits(t)[0]).toMatchObject({
      target: { domain: HOME_DOMAIN.domain },
      edit: { node_id: HOME_IDS.folder },
    });
  });

  it("keeps a new name typed before the drive was picked, for the drive's own to be renamed", async () => {
    const t = rig({ answer: kept });
    await opened();
    await enter("Session records");
    fireEvent.contextMenu(current(), { clientX: 200, clientY: 200 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Rename…" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.change(within(dialog).getByRole("textbox", { name: "New name" }), {
      target: { value: "Meetings" },
    });
    fireEvent.click(within(dialog).getByRole("radio", { name: "neuradrive" }));
    expect(within(dialog).getByRole("textbox", { name: "New name" })).toHaveValue("Meetings");
    fireEvent.click(within(dialog).getByRole("button", { name: "Rename" }));
    await waitFor(() => expect(edits(t)).toHaveLength(1));
    expect(edits(t)[0]).toMatchObject({
      target: { domain: TEAM_DOMAIN.domain },
      edit: { kind: "set_title", node_id: TEAM_IDS.sessions, title: "Meetings" },
    });
  });

  it("asks nothing in a stone of one drive", async () => {
    rig({ answer: kept });
    await opened();
    await enter("Notes");
    fireEvent.click(screen.getByRole("button", { name: "New file in Notes" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).queryByRole("group", { name: "Drive" })).toBeNull();
  });
});

describe("the inspector of a merged stone", () => {
  it("reads one drive's part, and another's when picked", async () => {
    const t = rig();
    await opened();
    await enter("Session records");
    const read = () =>
      t.calls
        .filter((c) => c.operation === "graph.view_node")
        .map((c) => [(c.input as ViewNode).target.domain, (c.input as ViewNode).node]);
    fireEvent.click(entry(/^Inspector/));
    await waitFor(() => expect(read()).toEqual([[RIVER_DOMAIN.domain, RIVER_IDS.sessions]]));
    const inspector = screen.getByRole("complementary", { name: "Inspector" });
    const drives = within(inspector).getByRole("group", { name: "Inspect in" });
    fireEvent.click(within(drives).getByRole("button", { name: "neuradrive" }));
    await waitFor(() => expect(read()).toHaveLength(2));
    expect(read()[1]).toEqual([TEAM_DOMAIN.domain, TEAM_IDS.sessions]);
  });
});

describe("the drives' pictures", () => {
  const shell = (pictures: DrivePictures): JourneyShell => ({
    openWindow: async () => undefined,
    LeafViewer: () => null,
    pictures,
  });
  const listed = (domain: string, name: string, size: number | null = 90) => ({
    domain,
    name,
    entryId: `${domain}/${name}`,
    size,
  });

  it("draws the picture a drive keeps in a settings folder, its own first, and letters for the rest", async () => {
    const read = vi.fn(async (_domain: string, _entry: string) => PICTURE);
    const list = vi.fn(async () => [
      listed("makidrive", "tgdrive-icon.svg"),
      listed("tgdrive", "tgdrive-icon.svg"),
      listed("makidrive", "neuradrive-icon.svg", MOST_CHARACTERS + 1),
      listed("makidrive", "makidrive-card.toml"),
    ]);
    const t = rig();
    await opened(shell({ list, read }));
    await waitFor(() =>
      expect(document.querySelector('[data-drive="tgdrive"] img')).toHaveAttribute(
        "src",
        `data:image/svg+xml;charset=utf-8,${encodeURIComponent(PICTURE)}`,
      ),
    );
    // One too large to be a picture is never brought to this device.
    expect(read.mock.calls).toEqual([["tgdrive", "tgdrive/tgdrive-icon.svg"]]);
    expect(document.querySelector('[data-drive="neuradrive"]')).toHaveTextContent("ne");
    expect(list.mock.calls).toEqual([["settings"]]);
    // `files.ls` and `files.drives` run a round of the drive's sync: never for a picture.
    expect(t.calls.some(({ operation }) => operation.startsWith("files."))).toBe(false);
  });

  it("finds those on the map where the window may not list files", async () => {
    const read = vi.fn(async (_domain: string, _entry: string) => PICTURE);
    rig();
    await opened(shell({ read }));
    await waitFor(() =>
      expect(document.querySelector('[data-drive="tgdrive"] img')).not.toBeNull(),
    );
    expect(read.mock.calls).toEqual([[HOME_DOMAIN.domain, `e-${HOME_IDS.icon}`]]);
  });

  it("keeps the letters when the picture cannot be read", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const read = vi.fn(async () => Promise.reject(new Error("not cached")));
    rig();
    await opened(shell({ read }));
    await waitFor(() => expect(read).toHaveBeenCalled());
    expect(document.querySelector('[data-drive="tgdrive"]')).toHaveTextContent("tg");
  });

  it("takes an SVG of a small size and nothing else", () => {
    expect(pictureOf(PICTURE)).toMatch(/^data:image\/svg\+xml/);
    expect(
      pictureOf(
        `\uFEFF<?xml version="1.0"?>\n<!-- a mark -->\n<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "x.dtd">\n${PICTURE}`,
      ),
    ).not.toBeNull();
    expect(pictureOf("<html><svg/></html>")).toBeNull();
    expect(pictureOf("<svgs/>")).toBeNull();
    expect(pictureOf("<!-- never closed <svg/>")).toBeNull();
    expect(pictureOf("javascript:alert(1)")).toBeNull();
    expect(pictureOf(PICTURE.replace("/>", `>${" ".repeat(MOST_CHARACTERS)}</svg>`))).toBeNull();
  });

  it("answers at once whatever the file holds", () => {
    const started = performance.now();
    expect(pictureOf(`${"<!---->".repeat(4_000)}x`)).toBeNull();
    expect(pictureOf(`${"<!--".repeat(8_000)}`)).toBeNull();
    expect(performance.now() - started).toBeLessThan(500);
  });

  it("names a drive by two letters", () => {
    expect(["tgdrive", "mgdrive", "neuradrive", "drive", "x"].map(driveLetters)).toEqual([
      "tg",
      "mg",
      "ne",
      "dr",
      "x",
    ]);
  });
});
