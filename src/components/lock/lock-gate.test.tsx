import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { WindowLockStateVm, WindowUnlockAnswerVm } from "@/lib/ipc/client";
import { LockGate } from "./lock-gate";

const STARTED_LOCKED: WindowLockStateVm = {
  locked: true,
  reason: "started_locked",
  unlockAvailable: false,
};

describe("LockGate", () => {
  it("renders Screen 09 copy with zero password or recovery inputs (Q3 Option B)", () => {
    const onUnlocked = vi.fn();
    const { container } = render(<LockGate state={STARTED_LOCKED} onUnlocked={onUnlocked} />);

    expect(screen.getByRole("heading", { level: 1, name: "Window locked" })).toBeInTheDocument();
    expect(screen.getByText("Sync and background work can continue.")).toBeInTheDocument();
    expect(
      screen.getByText("Your system will ask for your fingerprint or login password."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Unlock window" })).toBeEnabled();
    // P, R, and K never enter Mode::Shell.
    expect(container.querySelectorAll("input, textarea")).toHaveLength(0);
  });

  it("renders Screen 14 idle subtitle when reason is idle", () => {
    render(
      <LockGate
        state={{ locked: true, reason: "idle", unlockAvailable: false }}
        onUnlocked={vi.fn()}
      />,
    );

    expect(
      screen.getByText(
        "There was no input on this computer for 15 minutes. Sync and background work can continue.",
      ),
    ).toBeInTheDocument();
  });

  it("shows waiting status and honest Story 2.5 refusal without unlocking", async () => {
    let settle: (answer: WindowUnlockAnswerVm) => void = () => {};
    const requestUnlock = vi.fn(
      () =>
        new Promise<WindowUnlockAnswerVm>((resolve) => {
          settle = resolve;
        }),
    );
    const onUnlocked = vi.fn();

    render(
      <LockGate state={STARTED_LOCKED} onUnlocked={onUnlocked} requestUnlock={requestUnlock} />,
    );

    const button = screen.getByRole("button", { name: "Unlock window" });
    fireEvent.click(button);

    expect(button).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent("Waiting for the system…");
    expect(requestUnlock).toHaveBeenCalledTimes(1);

    await act(async () => {
      settle({
        unlocked: false,
        message: "System unlock is not enabled in this build.",
      });
    });

    expect(screen.getByText("System unlock is not enabled in this build.")).toBeInTheDocument();
    expect(onUnlocked).not.toHaveBeenCalled();
    expect(button).toBeEnabled();
  });

  it("calls onUnlocked when the system unlock seam succeeds", async () => {
    const requestUnlock = vi.fn(
      async (): Promise<WindowUnlockAnswerVm> => ({ unlocked: true, message: null }),
    );
    const onUnlocked = vi.fn();

    render(
      <LockGate state={STARTED_LOCKED} onUnlocked={onUnlocked} requestUnlock={requestUnlock} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Unlock window" }));

    await act(async () => {});
    expect(onUnlocked).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
