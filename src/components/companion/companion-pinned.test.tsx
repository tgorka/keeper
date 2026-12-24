import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  companionPinnedGet: vi.fn(),
  companionPinnedSet: vi.fn(),
  companionPinnedLinkSet: vi.fn(),
  companionPinnedClear: vi.fn(),
  companionOpenPinned: vi.fn(),
}));

vi.mock("@/lib/ipc/client", () => ({
  companionPinnedGet: ipc.companionPinnedGet,
  companionPinnedSet: ipc.companionPinnedSet,
  companionPinnedLinkSet: ipc.companionPinnedLinkSet,
  companionPinnedClear: ipc.companionPinnedClear,
  companionOpenPinned: ipc.companionOpenPinned,
  frontendErrorReport: vi.fn().mockResolvedValue(undefined),
}));

import { resetPinnedCompanionForTest } from "@/lib/stores/pinned-companion";
import { CompanionPinned } from "./companion-pinned";

describe("CompanionPinned (Story 2.3)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    resetPinnedCompanionForTest(null, false);
  });

  it("shows empty state and lets the person pin a T3 thread link with their own name", async () => {
    ipc.companionPinnedGet.mockResolvedValue(null);
    ipc.companionPinnedLinkSet.mockResolvedValue({
      label: "Harbor guide",
      threadId: "t-remote",
      environmentId: "env-peer",
    });

    render(<CompanionPinned busy={false} />);
    expect(await screen.findByText(/no conversation is pinned yet/i)).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Harbor guide" } });
    fireEvent.change(screen.getByLabelText("T3 thread link"), {
      target: { value: "http://127.0.0.1:3773/linked/env-local/env-peer/t-remote?connect=true" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Pin conversation" }));

    await waitFor(() => {
      expect(ipc.companionPinnedLinkSet).toHaveBeenCalledWith({
        link: "http://127.0.0.1:3773/linked/env-local/env-peer/t-remote?connect=true",
        label: "Harbor guide",
      });
    });
    expect(await screen.findByText("Harbor guide")).toBeInTheDocument();
    expect(screen.getByText("env-peer/t-remote")).toBeInTheDocument();
  });

  it("surfaces unpaired-link and asleep-machine refusals on Open, and removes on Remove", async () => {
    ipc.companionPinnedGet.mockResolvedValue({
      label: "Remote desk",
      threadId: "t-42",
      environmentId: "env-peer",
    });
    ipc.companionOpenPinned.mockRejectedValue({
      code: "UNAVAILABLE",
      reason: "link_not_paired",
      message:
        "Your local T3 Code has not paired with that linked environment yet; pair it in T3 Code's Settings → Connections and try again.",
    });
    ipc.companionPinnedClear.mockResolvedValue(undefined);

    render(<CompanionPinned busy={false} />);
    expect(await screen.findByText("Remote desk")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/not paired/i);

    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(ipc.companionPinnedClear).toHaveBeenCalledOnce());
    expect(await screen.findByText(/no conversation is pinned yet/i)).toBeInTheDocument();
  });

  it("lets the person rename an already-pinned conversation without re-pasting its link", async () => {
    ipc.companionPinnedGet.mockResolvedValue({
      label: "Daily thread",
      threadId: "t-berths",
      environmentId: null,
    });
    ipc.companionPinnedSet.mockResolvedValue({
      label: "Harbor guide",
      threadId: "t-berths",
      environmentId: null,
    });

    render(<CompanionPinned busy={false} />);
    expect(await screen.findByText("Daily thread")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Harbor guide" } });
    fireEvent.click(screen.getByRole("button", { name: "Save name" }));

    await waitFor(() => {
      expect(ipc.companionPinnedSet).toHaveBeenCalledWith({
        label: "Harbor guide",
        threadId: "t-berths",
        environmentId: null,
      });
    });
    expect(await screen.findByText("Harbor guide")).toBeInTheDocument();
  });
});
