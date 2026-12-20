/**
 * The detached journey window keeps a breadcrumb while the River view's chunk loads and after it
 * failed (journey E02 S4, INV-14: every state): the focus's domain, above the loading or failure
 * sentence, and never beside the map's own breadcrumb once the map is up. The chunk is mocked to
 * wait on a gate, or to fail its load.
 */
import { act, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  JOURNEY_FAILED_SENTENCE,
  JOURNEY_LOADING_SENTENCE,
} from "@/lib/contributions/journey-view";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { JourneyWindow } from "./journey-main";

const chunk = vi.hoisted(() => {
  let open = () => {};
  const state = {
    fail: false,
    gate: Promise.resolve(),
    close() {
      state.gate = new Promise<void>((resolve) => {
        open = resolve;
      });
    },
    open: () => open(),
  };
  return state;
});

vi.mock("@/components/graph-journey/river-view", async () => {
  await chunk.gate;
  if (chunk.fail) throw new Error("chunk failed");
  return {
    default: function MockRiver() {
      return (
        <nav aria-label="Breadcrumb">
          <ol>
            <li>tgdrive</li>
            <li>Notes</li>
            <li>Journal</li>
          </ol>
        </nav>
      );
    },
  };
});

vi.mock("@/lib/failure", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

const TARGET: LinkTargetVm = {
  kind: "view",
  view: "journey",
  focus: { kind: "node", server: "https://hq.example", domain: "tgdrive", node: "n-journal" },
};

function resolving() {
  resetCoreClientForTest({
    call: async () => TARGET,
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("unused")),
  } as unknown as CoreClient);
}

const SEARCH = `?link=${encodeURIComponent("keeper://view/journey?focus=x")}`;
const breadcrumbs = () => screen.getAllByRole("navigation", { name: "Breadcrumb" });

afterEach(() => {
  resetCoreClientForTest();
  chunk.fail = false;
  vi.restoreAllMocks();
});

describe("the detached window's breadcrumb before the map (INV-14)", () => {
  it("keeps the focus's domain above the failure sentence", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.fail = true;
    resolving();
    render(<JourneyWindow search={SEARCH} />);
    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    expect(breadcrumbs()).toHaveLength(1);
    expect(within(breadcrumbs()[0]).getByText("tgdrive")).toBeInTheDocument();
  });

  it("keeps it above the loading sentence, and gives way to the map's own", async () => {
    chunk.close();
    resolving();
    render(<JourneyWindow search={SEARCH} />);
    expect(await screen.findByText(JOURNEY_LOADING_SENTENCE)).toBeInTheDocument();
    expect(breadcrumbs()).toHaveLength(1);
    expect(within(breadcrumbs()[0]).getByText("tgdrive")).toBeInTheDocument();
    await act(async () => chunk.open());
    expect(await screen.findByText("Journal")).toBeInTheDocument();
    expect(screen.queryByText(JOURNEY_LOADING_SENTENCE)).toBeNull();
    expect(breadcrumbs()).toHaveLength(1);
  });
});
