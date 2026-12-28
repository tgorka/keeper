import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesNodeOfEntry: vi.fn(),
}));

import { desktopJourneyShell } from "@/lib/contributions/journey-shell";
import { filesNodeOfEntry } from "@/lib/ipc/client";
import type { NodeMark } from "@/lib/ipc/gen/NodeMark";

const mark = (lifecycle: string): NodeMark => ({
  id: "n-page",
  kind: "Resource",
  title: "Berths",
  lifecycle,
  titleGenerated: false,
});

describe("the node of a file that was made this moment", () => {
  beforeEach(() => vi.mocked(filesNodeOfEntry).mockReset());

  it("is asked of the drive's rows, which every system has", async () => {
    vi.mocked(filesNodeOfEntry).mockResolvedValueOnce(null).mockResolvedValueOnce(mark("active"));
    expect(await desktopJourneyShell.nodeOfEntry?.("alpha", "e-1")).toBeNull();
    expect(await desktopJourneyShell.nodeOfEntry?.("alpha", "e-1")).toBe("n-page");
    expect(filesNodeOfEntry).toHaveBeenLastCalledWith("alpha", "e-1");
  });

  it("is none once it was archived: that one is not on the map", async () => {
    vi.mocked(filesNodeOfEntry).mockResolvedValueOnce(mark("archived"));
    expect(await desktopJourneyShell.nodeOfEntry?.("alpha", "e-1")).toBeNull();
  });
});
