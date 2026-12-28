import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { resetPinnedCompanionForTest } from "@/lib/stores/pinned-companion";
import {
  companionMachine,
  companionPage,
  companionStatus,
  companionThread,
  linkedThread,
} from "../../../dev/companion-fixture";
import { nameOf } from "./all-places";
import { useAllPlaces } from "./all-places-here";
import { PinnedCompanionPlace, pinnedCompanionVm } from "./pinned-companion";
import { publishedStore } from "./published";

describe("pinnedCompanionVm (Story 2.3)", () => {
  const go = {
    open: vi.fn<() => Promise<string | null>>().mockResolvedValue(null),
    settings: vi.fn<() => null>().mockReturnValue(null),
  };

  it("publishes nothing when no conversation is pinned", () => {
    expect(
      pinnedCompanionVm({
        pinned: null,
        status: companionStatus(null),
        row: null,
        go,
      }),
    ).toBeNull();
  });

  it("names the stone by the setting's own label and opens it from its main act", async () => {
    const vm = pinnedCompanionVm({
      pinned: { label: "Harbor guide", threadId: "t-berths", environmentId: "env-peer" },
      status: companionStatus(null),
      row: null,
      go,
    });
    expect(vm).not.toBeNull();
    expect(vm?.title).toBe("Harbor guide");
    expect(vm?.reading.text).toBe("Linked");
    expect(vm?.face.acts[0].label).toBe("Open Harbor guide");
    expect(vm?.face.acts[0].main).toBe(true);
    expect(vm?.face.rows[0].detail).toContain("env-peer");

    await vm?.face.acts[0].run();
    expect(go.open).toHaveBeenCalledOnce();
  });

  it("reflects live state for a local conversation and companion-off state", () => {
    const working = pinnedCompanionVm({
      pinned: { label: "Local desk", threadId: "t-1", environmentId: null },
      status: companionStatus(null),
      row: companionThread("t-1", { title: "Berth map", state: "working" }),
      go,
    });
    expect(working?.reading).toMatchObject({ tone: "live", text: "Working" });

    const off = pinnedCompanionVm({
      pinned: { label: "Local desk", threadId: "t-1", environmentId: null },
      status: companionStatus("off"),
      row: null,
      go,
    });
    expect(off?.reading.text).toBe("Companion off");
    expect(off?.face.lead).toContain("switched off");
  });
});

describe("a conversation of the same id on two machines", () => {
  afterEach(() => {
    cleanup();
    resetCompanionForTest();
    resetPinnedCompanionForTest(null, false);
  });

  const birch = companionMachine("env-birch");
  const cedar = companionMachine("env-cedar", { state: "silent", heardAtMs: 5 });
  const rows = [
    linkedThread(birch, "t-1", { state: "needs_you" }),
    companionThread("t-1", { state: "working" }),
    linkedThread(cedar, "t-1", { state: "needs_you" }),
  ];
  const reading = () =>
    publishedStore.getState().places.find(({ id }) => id === "pinned-companion")?.reading.text;

  it.each([
    [null, "Working"],
    ["env-fixture", "Working"],
    ["env-birch", "Needs you"],
    // Its machine does not answer: how it was is not how it is.
    ["env-cedar", "Linked"],
    ["env-nobody", "Linked"],
  ])("says how the one that was pinned stands (%s)", (environmentId, text) => {
    resetPinnedCompanionForTest({ label: "Desk", threadId: "t-1", environmentId }, true);
    render(<PinnedCompanionPlace />);
    act(() =>
      companionStore.setState({
        on: true,
        status: companionStatus(null),
        active: companionPage(rows),
      }),
    );
    expect(reading()).toBe(text);
    // Whatever the companion put first.
    act(() => companionStore.setState({ active: companionPage([...rows].reverse()) }));
    expect(reading()).toBe(text);
  });
});

describe("the row in Places (all-in-river E04-REQ-03)", () => {
  afterEach(() => {
    cleanup();
    resetCompanionForTest();
    resetPinnedCompanionForTest(null, false);
  });

  function Rows() {
    const rows = useAllPlaces(useStore(publishedStore, (s) => s.places));
    return <output>{rows.map((row) => `${row.place}: ${nameOf(row)}`).join("\n")}</output>;
  }

  it("is there under the conversation's own name while one is pinned, for the menu alone had it", () => {
    const pin = (label: string | null) =>
      act(() =>
        resetPinnedCompanionForTest(
          label === null ? null : { label, threadId: "t-1", environmentId: null },
          true,
        ),
      );
    pin("Harbor guide");
    const { container } = render(
      <>
        <PinnedCompanionPlace />
        <Rows />
      </>,
    );
    expect(container).toHaveTextContent("pinned-companion: Harbor guide, Ready");
    pin(null);
    expect(container).not.toHaveTextContent("pinned-companion");
  });
});
