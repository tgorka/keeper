/**
 * An address and what can be done with it (graph-modules E07, D-83, D-89): a web page opens in the browser, by
 * mouse and by keyboard; anything else is asked about and goes through keeper's Rust; and what nobody knows is
 * shown and copied.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OUTSIDE, type OutsideNode } from "../../../dev/river-fixture";
import { type SourcesFakeOptions, sourcesFake } from "../../../dev/sources-fake";
import { SourceCard, type SourceCardProps } from "./source-card";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => {}) }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));
const writeText = vi.fn(async () => {});
beforeEach(() => vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } }));
afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

const OPEN = "Open in your browser";
const of = (kind: string) => {
  const node = OUTSIDE.find((one) => one.kind === kind);
  if (node === undefined) throw new Error(`the fixture has no ${kind}`);
  return node;
};
const card = (node: OutsideNode, more: Partial<SourceCardProps> = {}) => (
  <SourceCard
    key={node.id}
    kind={node.kind}
    address={node.address}
    needsSignIn={node.signIn}
    open={openUrl}
    at={{ server: "https://hq.example", domain: "tgdrive", node: node.id }}
    {...more}
  />
);
const show = (kind: string, more: Partial<SourceCardProps> = {}) => {
  const node = of(kind);
  const drawn = render(card(node, more));
  expect(screen.getByText(node.address)).toBeInTheDocument();
  return { ...node, ...drawn };
};
const button = (name: string) => screen.getByRole("button", { name });
const press = (name: string) => fireEvent.click(button(name));
/** The card of the fixture's node of `kind` over keeper's stand-in, and what that handed on. */
function asked(kind: string, options: SourcesFakeOptions = {}, more = {}) {
  const sources = sourcesFake(options);
  return { ...show(kind, { sources, ...more }), sources };
}
const question = () => screen.findByRole("group");
const ALWAYS = "Always on this computer";

describe("a web page's address (E07-REQ-03)", () => {
  it("opens once in the browser by the mouse, whole and unchanged", () => {
    const { address } = show("https");
    expect(openUrl).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: OPEN }));
    expect(openUrl).toHaveBeenCalledExactlyOnceWith(address);
  });

  it("opens once in the browser by the keyboard", async () => {
    const { address, container } = show("https");
    const button = screen.getByRole("button", { name: OPEN });
    button.focus();
    expect(button).toHaveFocus();
    // What a browser makes of Enter and of Space on a button: a click of no pointer.
    fireEvent.click(document.activeElement as Element, { detail: 0 });
    expect(openUrl).toHaveBeenCalledExactlyOnceWith(address);
    expect((await axe.run(container)).violations).toEqual([]);
  });

  it("says when the browser did not open, and can be tried again", async () => {
    vi.mocked(openUrl).mockRejectedValueOnce(new Error("no browser"));
    show("https");
    fireEvent.click(screen.getByRole("button", { name: OPEN }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "keeper could not open it in your browser.",
    );
    fireEvent.click(screen.getByRole("button", { name: OPEN }));
    await waitFor(() => expect(openUrl).toHaveBeenCalledTimes(2));
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("an address nothing here opens (E07-REQ-06)", () => {
  it("is shown with Copy, and has nothing to open", async () => {
    const { address } = show("carrier_pigeon");
    expect(screen.queryByRole("button", { name: OPEN })).toBeNull();
    expect(screen.queryByRole("link")).toBeNull();
    expect(screen.getAllByRole("button")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Copied"));
    expect(writeText).toHaveBeenCalledExactlyOnceWith(address);
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("says when it could not be copied", async () => {
    writeText.mockRejectedValueOnce(new Error("denied"));
    show("carrier_pigeon");
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("keeper could not copy it.");
    expect(screen.getByRole("status")).toHaveTextContent("");
  });
});

describe("an address that is no web page (E07-REQ-11)", () => {
  it("keeps the full address in the question when the Inspector already supplies Copy", async () => {
    const node = of("s3");
    render(card(node, { sources: sourcesFake({}), addressShown: true }));
    expect(screen.queryByText(node.address)).toBeNull();
    expect(screen.queryByRole("button", { name: "Copy" })).toBeNull();
    press("Open");
    await question();
    expect(screen.getByText(node.address)).toBeInTheDocument();
  });

  it("is asked about first, with the whole address, its scheme and who wrote it", async () => {
    const { address, sources, container } = asked("s3");
    expect(sources.handed).toEqual([]);
    press("Open");
    const it = await question();
    expect(it).toHaveFocus();
    expect(it).toHaveAccessibleName("Hand this address to the program this computer has for s3?");
    expect(screen.getByText(address)).toBeInTheDocument();
    expect(it).toHaveTextContent("Schemes3");
    expect(it).toHaveTextContent("Written byYou");
    expect(sources.handed).toEqual([]);
    expect((await axe.run(container)).violations).toEqual([]);
  });

  it("opens nothing when it is refused, by Cancel or by Escape", async () => {
    const { sources } = asked("s3");
    const outer = vi.fn();
    window.addEventListener("keydown", outer);
    press("Open");
    await question();
    press("Cancel");
    expect(screen.queryByRole("group")).toBeNull();
    await waitFor(() => expect(button("Open")).toHaveFocus());
    press("Open");
    fireEvent.keyDown(await question(), { key: "Escape" });
    expect(screen.queryByRole("group")).toBeNull();
    // The frame over the map stays: this Escape was the question's.
    expect(outer).not.toHaveBeenCalled();
    window.removeEventListener("keydown", outer);
    expect(sources.handed).toEqual([]);
  });

  it("opens once when it is allowed once, and asks again the next time", async () => {
    const { address, sources } = asked("s3");
    press("Open");
    await question();
    press("Open it");
    expect(await screen.findByText("Handed to the program for s3 addresses.")).toBeInTheDocument();
    expect(sources.handed).toEqual([address]);
    expect(button("Open")).toHaveFocus();
    press("Open");
    expect(await question()).toBeInTheDocument();
    expect(sources.handed).toEqual([address]);
  });

  it("opens without a question once it is always allowed, but for an address somebody else wrote", async () => {
    const theirs = (["agent", "person", "tool"] as const).map((by) => ({
      id: `by-${by}`,
      kind: "s3",
      title: "Theirs",
      address: "s3://tides/2025/",
      by,
    }));
    const { address, rerender, sources } = asked("s3", { nodes: [...OUTSIDE, ...theirs] });
    press("Open");
    await question();
    fireEvent.click(screen.getByRole("checkbox", { name: ALWAYS }));
    press("Open it");
    await waitFor(() => expect(sources.handed).toEqual([address]));
    press("Open");
    await waitFor(() => expect(sources.handed).toEqual([address, address]));
    expect(screen.queryByRole("group")).toBeNull();

    for (const [node, who] of [
      [theirs[0], "An agent"],
      [theirs[1], "Somebody else"],
      [theirs[2], "A program"],
    ] as const) {
      rerender(card(node, { sources }));
      press("Open");
      const it = await question();
      expect(it).toHaveTextContent(`Written by${who}`);
      expect(screen.queryByRole("checkbox")).toBeNull();
      expect(sources.handed).toHaveLength(2);
      press("Cancel");
    }
  });

  it("can be asked about again, from the moment it is always allowed", async () => {
    const { address, sources } = asked("s3");
    press("Open");
    await question();
    fireEvent.click(screen.getByRole("checkbox", { name: ALWAYS }));
    press("Open it");
    expect(
      await screen.findByText(
        "On this computer keeper opens s3 addresses you wrote without asking.",
      ),
    ).toBeInTheDocument();
    press("Ask me again");
    expect(await screen.findByText("keeper will ask again.")).toBeInTheDocument();
    press("Open");
    expect(await question()).toBeInTheDocument();
    expect(sources.handed).toEqual([address]);
  });

  it("says when keeper does not know who wrote it", async () => {
    const open = vi.fn(async () => ({
      state: "asks" as const,
      question: {
        address: "s3://tides/2026/",
        scheme: "s3",
        program: null,
        writtenBy: null,
        mayAlways: false,
      },
    }));
    asked("s3", {}, { sources: { open, askAgain: vi.fn() } });
    press("Open");
    expect(await question()).toHaveTextContent("Written bykeeper does not know");
  });

  it("asks at once where the press on its node brought the card", async () => {
    const { sources } = asked("relational", {}, { pressed: true });
    expect(await question()).toHaveTextContent("Written byAn agent");
    expect(sources.handed).toEqual([]);
  });
});

describe("a place in a program (E07-REQ-11, E07-REQ-16)", () => {
  const OBSIDIAN = { named: { obsidian: "Obsidian" } };

  it("is asked about with its scheme and the program the system names, and handed over whole", async () => {
    const { address, sources, container } = asked("program", OBSIDIAN);
    press("Open");
    const it = await question();
    expect(it).toHaveAccessibleName("Open this address in Obsidian?");
    expect(it).toHaveTextContent("Schemeobsidian");
    expect(it).toHaveTextContent("Opens inObsidian");
    expect(it).toHaveTextContent("Written byYou");
    expect(screen.getByText(address)).toBeInTheDocument();
    expect((await axe.run(container)).violations).toEqual([]);
    expect(sources.handed).toEqual([]);
    press("Open it");
    await waitFor(() => expect(sources.handed).toEqual([address]));
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("is asked about by its scheme alone where the system names no program", async () => {
    asked("program");
    press("Open");
    const it = await question();
    expect(it).toHaveAccessibleName(
      "Hand this address to the program this computer has for obsidian?",
    );
    expect(it).not.toHaveTextContent("Opens in");
  });

  it("goes without a question once it is allowed here, but not where an agent wrote it", async () => {
    const theirs = { ...of("program"), id: "s-agents", by: "agent" as const };
    const { address, rerender, sources } = asked("program", {
      ...OBSIDIAN,
      nodes: [...OUTSIDE, theirs],
    });
    press("Open");
    await question();
    fireEvent.click(screen.getByRole("checkbox", { name: ALWAYS }));
    press("Open it");
    await waitFor(() => expect(sources.handed).toEqual([address]));
    press("Open");
    await waitFor(() => expect(sources.handed).toEqual([address, address]));
    expect(screen.queryByRole("group")).toBeNull();

    rerender(card(theirs, { sources }));
    for (const times of [2, 3]) {
      press("Open");
      expect(await question()).toHaveTextContent("Written byAn agent");
      expect(screen.queryByRole("checkbox")).toBeNull();
      expect(sources.handed).toHaveLength(times);
      press("Open it");
      await waitFor(() => expect(sources.handed).toHaveLength(times + 1));
    }
  });

  it.each([
    "javascript:alert(1)",
    "file:///srv/tools/tide.sh",
    "keeper://d/tgdrive/node/a",
  ])("is shown and copied, and opens nowhere, where its scheme is refused: %s", (address) => {
    const sources = sourcesFake();
    render(card({ id: "s-old", kind: "program", title: "Old", address }, { sources }));
    expect(screen.getByText(address)).toBeInTheDocument();
    expect(screen.getAllByRole("button")).toHaveLength(1);
    expect(button("Copy")).toBeInTheDocument();
  });
});

describe("what comes of it", () => {
  it("shows a path in the file manager (E07-REQ-08)", async () => {
    const { address, sources } = asked("local_fs");
    press("Show in your file manager");
    expect(await question()).toHaveAccessibleName("Show this in your file manager?");
    press("Show it");
    expect(await screen.findByText("Shown in your file manager.")).toBeInTheDocument();
    expect(sources.handed).toEqual([address]);
  });

  it("says of a path that is not here that it is not (E07-REQ-09)", async () => {
    const { sources } = asked("local_fs", { here: () => false });
    press("Show in your file manager");
    await question();
    press("Show it");
    expect(await screen.findByText("This path is not on this computer.")).toBeInTheDocument();
    expect(sources.handed).toEqual([]);
  });

  it("says when there is no program for it, and offers Copy (E07-REQ-10)", async () => {
    const { address, sources } = asked("ssh_fs", { programs: ["s3"] });
    press("Open");
    await question();
    press("Open it");
    expect(await screen.findByText(/has no program for sftp addresses/)).toBeInTheDocument();
    expect(sources.handed).toEqual([]);
    press("Copy");
    await waitFor(() => expect(writeText).toHaveBeenCalledExactlyOnceWith(address));
  });

  it("says when it did not open, and can be tried again", async () => {
    const open = vi.fn().mockRejectedValueOnce({ message: "not opened: failed" });
    asked("s3", {}, { sources: { open, askAgain: vi.fn() } });
    press("Open");
    expect(await screen.findByRole("alert")).toHaveTextContent("keeper could not open it.");
    open.mockResolvedValueOnce({ state: "nothing" });
    press("Open");
    expect(
      await screen.findByText("keeper opens nothing for this kind of address."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("only shows it on keeper's page in a browser, which has no way out for it", () => {
    show("s3");
    expect(screen.getAllByRole("button")).toHaveLength(1);
    expect(button("Copy")).toBeInTheDocument();
    expect(screen.getByText(/opens this from its own window/)).toBeInTheDocument();
  });
});

describe("a source with a sign-in of its own (E07-REQ-12)", () => {
  it("says so, and a source without one says nothing of it", () => {
    const { unmount } = asked("s3");
    expect(screen.getByText(/This source needs a sign-in of its own/)).toBeInTheDocument();
    unmount();
    asked("relational");
    expect(screen.queryByText(/sign-in/)).toBeNull();
  });
});
