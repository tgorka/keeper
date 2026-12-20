import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", () => ({
  gitRetirementNotice: vi.fn(),
  gitRetirementDismiss: vi.fn(),
}));

import {
  GIT_RETIREMENT_DISMISS_LABEL,
  GIT_RETIREMENT_HERE_LABEL,
  GIT_RETIREMENT_NOTICE_SENTENCE,
  GIT_RETIREMENT_NOTICE_TITLE,
  GIT_RETIREMENT_OFFERED_LABEL,
  GitRetirementNotice,
} from "@/components/settings/git-retirement-notice";
import { gitRetirementDismiss, gitRetirementNotice } from "@/lib/ipc/client";

const mockNotice = vi.mocked(gitRetirementNotice);
const mockDismiss = vi.mocked(gitRetirementDismiss);

const SAMPLE_NOTICE = {
  decision: "D-43",
  drives: [
    { name: "r-notes", remoteHost: "git.example.org", here: true },
    { name: "s-notes", remoteHost: "forge.example.net", here: false },
  ],
};

beforeEach(() => {
  vi.clearAllMocks();
  mockNotice.mockResolvedValue(null);
  mockDismiss.mockResolvedValue(undefined);
});

describe("GitRetirementNotice", () => {
  it("renders nothing when there is no pending notice", async () => {
    const { container } = render(<GitRetirementNotice />);

    await waitFor(() => {
      expect(mockNotice).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByRole("region")).toBeNull();
    expect(container.firstChild).toBeNull();
  });

  it("renders the region with each retired drive's name, host, and provenance", async () => {
    mockNotice.mockResolvedValue(SAMPLE_NOTICE);

    render(<GitRetirementNotice />);

    const region = await screen.findByRole("region", { name: GIT_RETIREMENT_NOTICE_TITLE });
    expect(region.textContent).toContain(GIT_RETIREMENT_NOTICE_SENTENCE);
    expect(screen.getByText("r-notes")).toBeTruthy();
    expect(screen.getByText("git.example.org")).toBeTruthy();
    expect(screen.getByText(GIT_RETIREMENT_HERE_LABEL)).toBeTruthy();
    expect(screen.getByText("s-notes")).toBeTruthy();
    expect(screen.getByText("forge.example.net")).toBeTruthy();
    expect(screen.getByText(GIT_RETIREMENT_OFFERED_LABEL)).toBeTruthy();
  });

  it("dismisses the notice once and hides the region on success", async () => {
    mockNotice.mockResolvedValue(SAMPLE_NOTICE);

    render(<GitRetirementNotice />);

    await screen.findByRole("region", { name: GIT_RETIREMENT_NOTICE_TITLE });
    fireEvent.click(screen.getByRole("button", { name: GIT_RETIREMENT_DISMISS_LABEL }));

    await waitFor(() => {
      expect(screen.queryByRole("region")).toBeNull();
    });
    expect(mockDismiss).toHaveBeenCalledTimes(1);
  });

  it("keeps the region and shows an alert when dismiss rejects", async () => {
    mockNotice.mockResolvedValue(SAMPLE_NOTICE);
    mockDismiss.mockRejectedValue({ code: "internal", message: "disk full", retriable: false });

    render(<GitRetirementNotice />);

    await screen.findByRole("region", { name: GIT_RETIREMENT_NOTICE_TITLE });
    fireEvent.click(screen.getByRole("button", { name: GIT_RETIREMENT_DISMISS_LABEL }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("disk full");
    expect(screen.getByRole("region", { name: GIT_RETIREMENT_NOTICE_TITLE })).toBeTruthy();
  });
});
