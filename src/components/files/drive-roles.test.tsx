import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DRIVE_ROLES_SAVE_LABEL, DriveRoles } from "@/components/files/drive-roles";

const filesRoles = vi.fn(
  async (_domain: string, _drive: string): Promise<Record<string, string>> => ({
    sessions: "60-sessions",
  }),
);
const filesSetRoles = vi.fn(
  async (_domain: string, _drive: string, _roles: Record<string, string>): Promise<void> => {},
);

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    filesRoles: (d: string, r: string) => filesRoles(d, r),
    filesSetRoles: (d: string, r: string, roles: Record<string, string>) =>
      filesSetRoles(d, r, roles),
  };
});

describe("119.4-AC12 — a drive's roles on this device", () => {
  afterEach(() => {
    cleanup();
  });

  it("shows the stored roles and saves exactly the ticked ones with their folders", async () => {
    render(<DriveRoles domain="tgdrive" drive="main" />);

    const sessions = await screen.findByLabelText("Sessions folder");
    expect((sessions as HTMLInputElement).value).toBe("60-sessions");
    expect((screen.getByLabelText("Notes vault folder") as HTMLInputElement).disabled).toBe(true);

    fireEvent.click(screen.getByRole("checkbox", { name: "Notes vault" }));
    fireEvent.change(screen.getByLabelText("Notes vault folder"), {
      target: { value: "/10-notes/" },
    });
    fireEvent.click(screen.getByRole("checkbox", { name: "Recordings" }));
    fireEvent.click(screen.getByRole("button", { name: DRIVE_ROLES_SAVE_LABEL }));

    await waitFor(() => expect(filesSetRoles).toHaveBeenCalledTimes(1));
    expect(filesRoles).toHaveBeenCalledWith("tgdrive", "main");
    // The recordings role at the drive's root is "", never left out.
    expect(filesSetRoles).toHaveBeenCalledWith("tgdrive", "main", {
      notes: "10-notes",
      recordings: "",
      sessions: "60-sessions",
    });
  });
});
