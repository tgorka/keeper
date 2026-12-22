/**
 * The River view over several drives: one root, one stone for folders of one name, each thing marked
 * with its drives, and a choice of drive wherever something is written. The drives' own pictures are
 * read from a `settings` folder of theirs, and nothing but a picture is taken from it.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphEditInput, ViewNode } from "@/lib/core/gen/operations";
import {
  HOME_DOMAIN,
  HOME_IDS,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  TEAM_DOMAIN,
  TEAM_IDS,
} from "../../../dev/river-fixture";
import {
  type RiverTransport,
  type RiverTransportOptions,
  riverTransport,
} from "../../../dev/river-transport";
import { MOST_CHARACTERS, pictureOf, resetDriveIconsForTest } from "./drive-icons";
import { driveLetters } from "./drive-marks";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";
import { FIRST_WAIT_MS } from "./use-river";

const PICTURE = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"/>';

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
    expect(settings).toHaveAccessibleName("settings, in neuradrive, makidrive");
    // No drive is a folder in it.
    expect(within(list).queryByRole("link", { name: /^(neuradrive|makidrive)/ })).toBeNull();
    // Each drive is watched for changes.
    expect(t.watching()).toBe(3);
  });

  it("walks into a merged stone and back, one breadcrumb all the way", async () => {
    rig();
    await opened();
    await enter("Agents");
    expect(bank()[0]).toEqual(["Workflows", ["tgdrive", "neuradrive"]]);
    const crumbs = screen.getByRole("navigation", { name: "Breadcrumb" });
    expect(
      within(crumbs)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["All drives", "Agents"]);
    fireEvent.click(within(crumbs).getByRole("button", { name: "All drives" }));
    await screen.findByRole("list", { name: "All drives entries" });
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
      ["agents", ["neuradrive"]],
      ["Company wiki", ["neuradrive"]],
      ["settings", ["neuradrive", "makidrive"]],
    ]);
    fireEvent.click(entry(/^neuradrive/));
    await waitFor(() => expect(bank()).toEqual([["settings", ["makidrive"]]]));
    // The last one stays.
    expect(toggle("makidrive")).toBeDisabled();
    expect(entry(/^makidrive/)).toBeDisabled();
    fireEvent.keyDown(window, { key: "Escape" });
    // Closing the filter puts the map back whole.
    fireEvent.click(screen.getByRole("button", { name: "Filter in All drives" }));
    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    await waitFor(() => expect(bank()[0]).toEqual(["Notes", ["tgdrive"]]));
  });

  it("is left out of a search too", async () => {
    rig();
    await opened();
    fireEvent.change(screen.getByRole("searchbox", { name: "Search All drives" }), {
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
  const shell = (readFile: JourneyShell["readFile"]): JourneyShell => ({
    openWindow: async () => undefined,
    LeafViewer: () => null,
    readFile,
  });

  it("draws a drive's own picture from a settings folder, and letters for the rest", async () => {
    const readFile = vi.fn(async () => PICTURE);
    rig();
    await opened(shell(readFile));
    await waitFor(() =>
      expect(document.querySelector('[data-drive="tgdrive"] img')).toHaveAttribute(
        "src",
        `data:image/svg+xml;charset=utf-8,${encodeURIComponent(PICTURE)}`,
      ),
    );
    expect(readFile.mock.calls).toEqual([[HOME_DOMAIN.domain, `e-${HOME_IDS.icon}`]]);
    expect(document.querySelector('[data-drive="neuradrive"]')).toHaveTextContent("ne");
  });

  it("keeps the letters when the picture cannot be read", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const readFile = vi.fn(async () => Promise.reject(new Error("not cached")));
    rig();
    await opened(shell(readFile));
    await waitFor(() => expect(readFile).toHaveBeenCalled());
    expect(document.querySelector('[data-drive="tgdrive"]')).toHaveTextContent("tg");
  });

  it("takes an SVG of a small size and nothing else", () => {
    expect(pictureOf(PICTURE)).toMatch(/^data:image\/svg\+xml/);
    expect(pictureOf(`<?xml version="1.0"?>\n<!-- a mark -->\n${PICTURE}`)).not.toBeNull();
    expect(pictureOf("<html><svg/></html>")).toBeNull();
    expect(pictureOf("javascript:alert(1)")).toBeNull();
    expect(pictureOf(PICTURE.replace("/>", `>${" ".repeat(MOST_CHARACTERS)}</svg>`))).toBeNull();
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
