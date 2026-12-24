import { describe, expect, it, vi } from "vitest";
import { companionStatus, companionThread } from "../../../dev/companion-fixture";
import { pinnedCompanionVm } from "./pinned-companion";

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
