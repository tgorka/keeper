import { render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", () => ({
  gitRetirementNotice: vi.fn(),
  gitRetirementDismiss: vi.fn(),
}));

import { GIT_RETIREMENT_NOTICE_TITLE } from "@/components/settings/git-retirement-notice";
import { SyncSection } from "@/components/settings/sync-section";
import { gitRetirementDismiss, gitRetirementNotice } from "@/lib/ipc/client";

const mockNotice = vi.mocked(gitRetirementNotice);
const mockDismiss = vi.mocked(gitRetirementDismiss);

beforeEach(() => {
  vi.clearAllMocks();
  mockNotice.mockResolvedValue(null);
  mockDismiss.mockResolvedValue(undefined);
});

describe("SyncSection", () => {
  it("renders nothing while closed", () => {
    const { container } = render(<SyncSection open={false} />);
    expect(container.firstChild).toBeNull();
    expect(mockNotice).not.toHaveBeenCalled();
  });

  it("mounts the git retirement notice when open", async () => {
    mockNotice.mockResolvedValue({
      decision: "D-43",
      drives: [{ name: "r-notes", remoteHost: "git.example.org", here: true }],
    });

    render(<SyncSection open />);

    await waitFor(() => {
      expect(screen.getByRole("region", { name: GIT_RETIREMENT_NOTICE_TITLE })).toBeInTheDocument();
    });
  });
});
