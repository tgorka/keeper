/**
 * The detached journey window's entry (journey E02 S4; E02-REQ-32, INV-14): its `?link=` is
 * resolved through `link.resolve` (a fake `CoreClient`; nothing here parses a link), the same lazy
 * River view mounts at the node it focuses with the breadcrumb from the domain's root, and the
 * document's title follows the focus. A link that opens no node says so, under a crumb.
 */
import { act, render, screen, waitFor, within } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphRiverInput } from "@/lib/core/gen/operations";
import { hasWords } from "@/lib/hand-over";
import { journeyClose, journeyHoldClose } from "@/lib/ipc/client";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../dev/river-fixture";
import {
  JourneyWindow,
  journeyTitle,
  linkOf,
  NOT_A_NODE_SENTENCE,
  RESOLVING_CRUMB,
} from "./journey-main";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  journeyHoldClose: vi.fn(async () => {}),
  journeyClose: vi.fn(async () => {}),
  windowEditsOpen: vi.fn(() => new Promise(() => {})),
}));

const JOURNAL_LINK = `keeper://d/tgdrive/node/${RIVER_IDS.journal}`;
const VIEW_LINK = `keeper://view/journey?focus=${encodeURIComponent(JOURNAL_LINK)}`;

const JOURNAL_TARGET: LinkTargetVm = {
  kind: "view",
  view: "journey",
  focus: { kind: "node", server: RIVER_DOMAIN.server, domain: "tgdrive", node: RIVER_IDS.journal },
};

function fakeClient(resolve: (link: string) => Promise<LinkTargetVm>) {
  const seen = { resolved: [] as string[], rivers: [] as GraphRiverInput[] };
  const client = {
    async call(operation: string, input: unknown) {
      if (operation === "link.resolve") {
        const link = (input as { link: string }).link;
        seen.resolved.push(link);
        return resolve(link);
      }
      if (operation === "app.domains") return { domains: [RIVER_DOMAIN] };
      if (operation === "graph.river") {
        seen.rivers.push(input as GraphRiverInput);
        return riverFrame(input as GraphRiverInput);
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
  return seen;
}

const crumbs = () =>
  within(screen.getByRole("navigation", { name: "Breadcrumb" }))
    .getAllByRole("listitem")
    .map((li) => li.textContent);

afterEach(() => {
  resetCoreClientForTest();
  document.title = "";
});

describe("the journey window's entry", () => {
  it("shows what keeper has to say of the text that is written in it", async () => {
    render(<JourneyWindow search="" />);
    act(() => void toast.error("The disk is full. Save the file."));
    expect(await screen.findByText("The disk is full. Save the file.")).toBeVisible();
  });

  it("finishes its own close while something typed in it is nowhere else", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const { unmount } = render(<JourneyWindow search="" />);
    expect(journeyHoldClose).not.toHaveBeenCalled();
    const over = hasWords();
    const closes = vi.mocked(journeyHoldClose).mock.lastCall?.[0];
    closes?.();
    await waitFor(() => expect(journeyClose).toHaveBeenCalledOnce());
    over();
    expect(vi.mocked(journeyHoldClose).mock.lastCall).toEqual([null]);
    unmount();
    vi.unstubAllGlobals();
  });

  it("reads its link from the URL and titles a focus", () => {
    expect(linkOf(`?link=${encodeURIComponent(VIEW_LINK)}`)).toBe(VIEW_LINK);
    expect(linkOf("?link=")).toBeNull();
    expect(linkOf("")).toBeNull();
    expect(journeyTitle("Journal")).toBe("keeper · Journal");
    expect(journeyTitle("  ")).toBe("keeper");
    // As Rust's `window_title`: controls and byte-order marks gone, at most 120 characters.
    expect(journeyTitle("Jour\u0000nal\u001b\u0085\ufeff")).toBe("keeper · Journal");
    expect(journeyTitle("\u0007 \t")).toBe("keeper");
    expect(journeyTitle("é".repeat(500))).toBe(`keeper · ${"é".repeat(120)}`);
  });

  it("resolves ?link= through link.resolve and shows the breadcrumb from the root to Journal", async () => {
    const seen = fakeClient(async () => JOURNAL_TARGET);
    render(<JourneyWindow search={`?link=${encodeURIComponent(VIEW_LINK)}`} />);
    // The breadcrumb is there while the link resolves (INV-14).
    expect(crumbs()).toEqual([RESOLVING_CRUMB]);
    await waitFor(() => expect(crumbs()).toEqual(["tgdrive", "Notes", "Journal"]));
    expect(seen.resolved).toEqual([VIEW_LINK]);
    expect(seen.rivers[0]).toMatchObject({
      target: { server: RIVER_DOMAIN.server, domain: "tgdrive" },
      focus: RIVER_IDS.journal,
    });
    await waitFor(() => expect(document.title).toBe("keeper · Journal"));
    // Detached: no way into keeper's Settings from here.
    expect(screen.queryByRole("button", { name: "Settings › Drives" })).toBeNull();
  });

  it("says a link that opens no node does not, under a crumb", async () => {
    const seen = fakeClient(async () => ({ kind: "view", view: "graph" }));
    render(<JourneyWindow search={`?link=${encodeURIComponent("keeper://view/graph")}`} />);
    expect(await screen.findByText(NOT_A_NODE_SENTENCE)).toBeInTheDocument();
    expect(crumbs()).toEqual(["No node"]);
    expect(seen.rivers).toHaveLength(0);
  });

  it("says a link link.resolve refuses does not open a node", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    fakeClient(() =>
      Promise.reject({
        code: "INVALID_ARGUMENT",
        reason: "invalid_link",
        message: "no",
        retryable: false,
      }),
    );
    render(<JourneyWindow search={`?link=${encodeURIComponent("keeper://d/x")}`} />);
    expect(await screen.findByText(NOT_A_NODE_SENTENCE)).toBeInTheDocument();
    quiet.mockRestore();
  });

  it("asks nothing without a link", async () => {
    const seen = fakeClient(async () => JOURNAL_TARGET);
    render(<JourneyWindow search="" />);
    expect(await screen.findByText(NOT_A_NODE_SENTENCE)).toBeInTheDocument();
    expect(seen.resolved).toEqual([]);
  });
});
