import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "@/components/ui/tooltip";

const openPinned = vi.hoisted(() => vi.fn());
const toastError = vi.hoisted(() => vi.fn());

vi.mock("@/lib/ipc/client", () => ({
  companionPinnedGet: vi.fn(),
  companionPinnedSet: vi.fn(),
  companionPinnedLinkSet: vi.fn(),
  companionPinnedClear: vi.fn(),
  companionOpenPinned: openPinned,
  frontendErrorReport: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: toastError }),
}));

import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { resetPinnedCompanionForTest } from "@/lib/stores/pinned-companion";
import { PinnedCompanionButton } from "./pinned-companion-button";

describe("PinnedCompanionButton (Story 2.3)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    resetPinnedCompanionForTest(null, true);
  });

  it("renders nothing when no conversation is pinned", () => {
    const { container } = render(
      <TooltipProvider>
        <PinnedCompanionButton collapsed={false} />
      </TooltipProvider>,
    );
    expect(container).toBeEmptyDOMElement();
  });

  it("shows the setting's own label in expanded and collapsed rail and opens on click", async () => {
    resetPinnedCompanionForTest(
      { label: "Harbor guide", threadId: "t-berths", environmentId: null },
      true,
    );
    openPinned.mockResolvedValue(true);

    const { rerender } = render(
      <TooltipProvider>
        <PinnedCompanionButton collapsed={false} />
      </TooltipProvider>,
    );
    const expanded = screen.getByRole("button", { name: "Harbor guide" });
    fireEvent.click(expanded);
    await waitFor(() => expect(openPinned).toHaveBeenCalledOnce());
    expect(toastError).not.toHaveBeenCalled();

    rerender(
      <TooltipProvider>
        <PinnedCompanionButton collapsed={true} />
      </TooltipProvider>,
    );
    expect(screen.getByRole("button", { name: "Harbor guide" })).toBeInTheDocument();
  });

  it("offers the other place in its menu, where the companion can stand in this window", async () => {
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, companionInside: true } as never,
    });
    resetCompanionInsideForTest({ main: true });
    resetPinnedCompanionForTest(
      { label: "Harbor guide", threadId: "t-berths", environmentId: null },
      true,
    );
    openPinned.mockResolvedValue(true);
    render(
      <TooltipProvider>
        <PinnedCompanionButton collapsed={false} />
      </TooltipProvider>,
    );
    fireEvent.contextMenu(screen.getByRole("button", { name: "Harbor guide" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Open in a separate window" }));
    await waitFor(() => expect(openPinned).toHaveBeenCalledOnce());
    resetCompanionInsideForTest();
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
  });

  it("surfaces a refusal toast when the other machine is asleep", async () => {
    resetPinnedCompanionForTest(
      { label: "Remote desk", threadId: "t-remote", environmentId: "env-peer" },
      true,
    );
    openPinned.mockRejectedValue({
      code: "UNAVAILABLE",
      reason: "peer_unreachable",
      message: "The other machine did not answer — it may be asleep or offline.",
    });

    render(
      <TooltipProvider>
        <PinnedCompanionButton collapsed={false} />
      </TooltipProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Remote desk" }));
    await waitFor(() => {
      expect(toastError).toHaveBeenCalledWith(
        "The other machine did not answer — it may be asleep or offline.",
      );
    });
  });
});
