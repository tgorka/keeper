import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  BACKGROUND_SERVICE_LABEL,
  BackgroundServiceRow,
} from "@/components/settings/background-service-row";
import { type DaemonServiceVm, daemonServiceGet, daemonServiceSet } from "@/lib/ipc/client";

vi.mock("@/lib/ipc/client", () => ({
  daemonServiceGet: vi.fn(),
  daemonServiceSet: vi.fn(),
}));

const toastError = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: { error: toastError } }));

const OFF: DaemonServiceVm = { on: false, setBy: null, note: null };
const ON: DaemonServiceVm = {
  on: true,
  setBy: null,
  note: "keeper's background service starts at your next login.",
};
const NIX: DaemonServiceVm = {
  on: true,
  setBy: "Set by your system configuration",
  note: "keeper keeps answering on this computer while its window is closed.",
};

// What Rust answers on macOS while Login Items › Allow in the Background is off for keeper.
const NOT_ALLOWED: DaemonServiceVm = {
  on: true,
  setBy: null,
  note:
    "macOS is not letting keeper's background service run. " +
    "Turn keeper on under System Settings › General › Login Items › Allow in the Background.",
};

const getMock = vi.mocked(daemonServiceGet);
const setMock = vi.mocked(daemonServiceSet);

beforeEach(() => {
  getMock.mockReset();
  setMock.mockReset();
  toastError.mockReset();
});

function theSwitch() {
  return screen.findByRole("switch", { name: BACKGROUND_SERVICE_LABEL });
}

describe("BackgroundServiceRow", () => {
  it("is absent where Rust does not answer (not Linux)", async () => {
    getMock.mockRejectedValue({
      code: "unsupported",
      message: "keeper's background service has no switch on this system yet",
      accountId: null,
      retriable: false,
    });
    render(<BackgroundServiceRow open />);
    await waitFor(() => expect(getMock).toHaveBeenCalled());
    expect(screen.queryByRole("switch", { name: BACKGROUND_SERVICE_LABEL })).toBeNull();
  });

  it("on a Nix install is disabled and says who sets it", async () => {
    getMock.mockResolvedValue(NIX);
    render(<BackgroundServiceRow open />);
    const control = await theSwitch();
    expect(control).toBeDisabled();
    expect(control).toBeChecked();
    expect(screen.getByText("Set by your system configuration")).toBeInTheDocument();
    expect(screen.getByText(NIX.note as string)).toBeInTheDocument();
  });

  it("a toggle calls set and shows Rust's answer", async () => {
    getMock.mockResolvedValue(OFF);
    setMock.mockResolvedValue(ON);
    render(<BackgroundServiceRow open />);
    const control = await theSwitch();
    expect(control).not.toBeChecked();
    await act(async () => {
      fireEvent.click(control);
    });
    expect(setMock).toHaveBeenCalledWith(true);
    expect(await theSwitch()).toBeChecked();
    expect(screen.getByText(ON.note as string)).toBeInTheDocument();
  });

  it("is disabled while a switch is in flight", async () => {
    getMock.mockResolvedValue(OFF);
    let settle: (value: DaemonServiceVm) => void = () => {};
    setMock.mockReturnValue(
      new Promise<DaemonServiceVm>((resolve) => {
        settle = resolve;
      }),
    );
    render(<BackgroundServiceRow open />);
    const control = await theSwitch();
    await act(async () => {
      fireEvent.click(control);
    });
    expect(setMock).toHaveBeenCalledWith(true);
    expect(control).toBeDisabled();
    await act(async () => {
      settle(ON);
    });
    await waitFor(() => expect(control).not.toBeDisabled());
    expect(control).toBeChecked();
  });

  it("on macOS says where to allow it in the background (E03-REQ-12)", async () => {
    getMock.mockResolvedValue(NOT_ALLOWED);
    render(<BackgroundServiceRow open />);
    const control = await theSwitch();
    expect(control).toBeChecked();
    expect(control).not.toBeDisabled();
    expect(
      screen.getByText(/System Settings › General › Login Items › Allow in the Background/),
    ).toBeInTheDocument();
  });

  it("a failure reverts the switch and says why in Rust's words", async () => {
    getMock.mockResolvedValue(OFF);
    setMock.mockRejectedValue({
      code: "internal",
      message: "systemctl --user enable keeperd.service failed: Failed to connect to bus",
      accountId: null,
      retriable: false,
    });
    render(<BackgroundServiceRow open />);
    const control = await theSwitch();
    await act(async () => {
      fireEvent.click(control);
    });
    expect(setMock).toHaveBeenCalledWith(true);
    await waitFor(() => expect(control).not.toBeChecked());
    expect(toastError).toHaveBeenCalledWith(
      "systemctl --user enable keeperd.service failed: Failed to connect to bus",
    );
  });
});
