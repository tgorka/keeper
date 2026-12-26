import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({ companionTellGet: vi.fn(), companionTellSet: vi.fn() }));
vi.mock("@/lib/ipc/companion-inside", () => ipc);
vi.mock("@/lib/failure", () => ({ logFailure: () => () => {} }));

import { CompanionTell } from "./companion-tell";

const NAME = "Tell me when an agent needs me";

describe("Settings › Companion › notices", () => {
  beforeEach(() => vi.resetAllMocks());

  it("shows what is kept and keeps what the person chooses", async () => {
    ipc.companionTellGet.mockResolvedValue(true);
    ipc.companionTellSet.mockResolvedValue(undefined);
    render(<CompanionTell />);
    const one = await screen.findByRole("switch", { name: NAME });
    expect(one).toBeChecked();
    expect(one).toHaveAccessibleDescription(/never what is asked/);
    fireEvent.click(one);
    await waitFor(() => expect(one).not.toBeChecked());
    expect(ipc.companionTellSet).toHaveBeenCalledWith(false);
  });

  it("stays as it was and says why when it was not kept", async () => {
    ipc.companionTellGet.mockResolvedValue(true);
    ipc.companionTellSet.mockRejectedValue({ code: "internal", message: "The disk is full." });
    render(<CompanionTell />);
    const one = await screen.findByRole("switch", { name: NAME });
    fireEvent.click(one);
    expect(await screen.findByRole("alert")).toHaveTextContent("The disk is full.");
    expect(one).toBeChecked();
  });

  it("is not there where it cannot be read", async () => {
    ipc.companionTellGet.mockRejectedValue(new Error("none"));
    const { container } = render(<CompanionTell />);
    await Promise.resolve();
    expect(container).toBeEmptyDOMElement();
  });
});
