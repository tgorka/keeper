import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { UnlockScreenKind, UnlockStateVm, UnlockSubmitVm } from "@/lib/lock/unlock-ipc";
import { UnlockScreen, type UnlockScreenIpc } from "./unlock-screen";

function mockIpc(overrides?: Partial<UnlockScreenIpc>): UnlockScreenIpc {
  return {
    getState: vi.fn(async (): Promise<UnlockStateVm> => ({ screen: "entry", message: null })),
    submit: vi.fn(
      async (): Promise<UnlockSubmitVm> => ({
        outcome: "opened",
        screen: "entry",
        message: null,
      }),
    ),
    retry: vi.fn(async (): Promise<UnlockStateVm> => ({ screen: "entry", message: null })),
    ...overrides,
  };
}

describe("UnlockScreen", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("renders the 1Password entry screen with native password input, no reveal control, and zero storage access", async () => {
    const getItemSpy = vi.spyOn(Storage.prototype, "getItem");
    const setItemSpy = vi.spyOn(Storage.prototype, "setItem");
    const ipc = mockIpc();
    render(<UnlockScreen ipc={ipc} />);

    const input = (await screen.findByLabelText("Key from 1Password")) as HTMLInputElement;
    expect(screen.getByRole("heading", { level: 1, name: "Unlock keeper" })).toBeInTheDocument();
    expect(input.type).toBe("password");
    expect(input.autocomplete).toBe("current-password");
    expect(input).toHaveAttribute("spellcheck", "false");
    // No secret-reveal button or checkbox.
    expect(screen.queryByRole("button", { name: /show|reveal/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Unlock keeper" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Use the recovery key" })).toBeInTheDocument();
    expect(screen.getByText(/Sync is paused\./)).toBeInTheDocument();
    expect(getItemSpy).not.toHaveBeenCalled();
    expect(setItemSpy).not.toHaveBeenCalled();
  });

  it("submits the 1Password key single-flight, clears immediately, shows checking status, and refocuses on refusal without echoing secrets", async () => {
    let settle: (value: UnlockSubmitVm) => void = () => {};
    const submit = vi.fn(
      () =>
        new Promise<UnlockSubmitVm>((resolve) => {
          settle = resolve;
        }),
    );
    const ipc = mockIpc({ submit });
    const { container } = render(<UnlockScreen ipc={ipc} />);

    const input = (await screen.findByLabelText("Key from 1Password")) as HTMLInputElement;
    const secret = "wrong-1p-secret-999";
    fireEvent.change(input, { target: { value: secret } });
    expect(screen.getByRole("button", { name: "Unlock keeper" })).toBeEnabled();

    fireEvent.submit(input.closest("form") as HTMLFormElement);

    // Cleared immediately on submit; controls locked while checking.
    expect(input.value).toBe("");
    expect(input).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent("Checking the key…");
    expect(submit).toHaveBeenCalledTimes(1);
    expect(submit).toHaveBeenCalledWith("entry", secret);

    // A second submit during flight is ignored.
    fireEvent.submit(input.closest("form") as HTMLFormElement);
    expect(submit).toHaveBeenCalledTimes(1);

    await act(async () => {
      settle({
        outcome: "entry_refused",
        screen: "entry",
        message: "That key did not open keeper. Check the entry and try again.",
      });
    });

    expect(
      screen.getByText("That key did not open keeper. Check the entry and try again."),
    ).toBeInTheDocument();
    expect(input).toBeEnabled();
    expect(input.value).toBe("");
    expect(input).toHaveAttribute("aria-invalid", "true");
    // Zero secret text anywhere in the rendered DOM.
    expect(container.textContent).not.toContain(secret);
  });

  it("switches to the recovery sheet, clears typed secrets, distinguishes checksum vs wrong-key refusal (Q4 Option A), and switches back", async () => {
    const submit = vi
      .fn<UnlockScreenIpc["submit"]>()
      .mockResolvedValueOnce({
        outcome: "recovery_checksum",
        screen: "entry",
        message:
          "A character of this key does not match its checksum. Check each group on the sheet and try again.",
      })
      .mockResolvedValueOnce({
        outcome: "recovery_refused",
        screen: "entry",
        message: "That key did not open keeper. Check the sheet and try again.",
      });
    const ipc = mockIpc({ submit });
    const { container } = render(<UnlockScreen ipc={ipc} />);

    const entryInput = (await screen.findByLabelText("Key from 1Password")) as HTMLInputElement;
    fireEvent.change(entryInput, { target: { value: "partial-1p-entry" } });

    fireEvent.click(screen.getByRole("button", { name: "Use the recovery key" }));

    const recoveryInput = (await screen.findByLabelText("Recovery key")) as HTMLInputElement;
    expect(
      screen.getByRole("heading", { level: 1, name: "Use the recovery key" }),
    ).toBeInTheDocument();
    expect(recoveryInput.type).toBe("password");
    expect(recoveryInput.autocomplete).toBe("off");
    expect(recoveryInput).toHaveAttribute("spellcheck", "false");
    expect(screen.queryByRole("button", { name: /show|reveal/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
    expect(recoveryInput.value).toBe("");
    expect(container.textContent).not.toContain("partial-1p-entry");

    // 1. Checksum mismatch (TextError::Sum -> Q4 Option A distinct message).
    const badChecksum = "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG-HHHH-JJJJ-KKKK-MMMM-NNNN-PP";
    fireEvent.change(recoveryInput, { target: { value: badChecksum } });
    fireEvent.submit(recoveryInput.closest("form") as HTMLFormElement);

    expect(
      await screen.findByText(
        "A character of this key does not match its checksum. Check each group on the sheet and try again.",
      ),
    ).toBeInTheDocument();
    expect(submit).toHaveBeenNthCalledWith(1, "recovery", badChecksum);
    expect(recoveryInput.value).toBe("");
    expect(container.textContent).not.toContain(badChecksum);

    // 2. Wrong recovery key or wrong length (row 52 verbatim).
    const wrongRecovery = "YYYY-ZZZZ";
    fireEvent.change(recoveryInput, { target: { value: wrongRecovery } });
    fireEvent.submit(recoveryInput.closest("form") as HTMLFormElement);

    expect(
      await screen.findByText("That key did not open keeper. Check the sheet and try again."),
    ).toBeInTheDocument();
    expect(submit).toHaveBeenNthCalledWith(2, "recovery", wrongRecovery);
    expect(recoveryInput.value).toBe("");
    expect(container.textContent).not.toContain(wrongRecovery);

    // Switching back clears input and error.
    fireEvent.change(recoveryInput, { target: { value: "TEMP-KEY" } });
    fireEvent.click(screen.getByRole("button", { name: "Use 1Password" }));
    const backInput = (await screen.findByLabelText("Key from 1Password")) as HTMLInputElement;
    expect(backInput.value).toBe("");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("renders Screen 07 when keeper-key is unavailable and transitions to entry when Try again succeeds", async () => {
    const retry = vi.fn(
      async (): Promise<UnlockStateVm> => ({
        screen: "entry",
        message: null,
      }),
    );
    const ipc = mockIpc({
      getState: vi.fn(
        async (): Promise<UnlockStateVm> => ({
          screen: "service_unavailable",
          message: null,
        }),
      ),
      retry,
    });
    render(<UnlockScreen ipc={ipc} />);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Keeper cannot start" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("The keeper service is unavailable. Start it to unlock keeper."),
    ).toBeInTheDocument();
    expect(screen.queryByLabelText("Key from 1Password")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(retry).toHaveBeenCalledTimes(1));
    expect(await screen.findByLabelText("Key from 1Password")).toBeInTheDocument();
  });

  it("transitions to a read-only diagnostic screen when submit reports a post-handoff rollback failure", async () => {
    const ipc = mockIpc({
      submit: vi.fn(
        async (): Promise<UnlockSubmitVm> => ({
          outcome: "diagnostic",
          screen: "store_damaged",
          message: null,
        }),
      ),
    });
    render(<UnlockScreen ipc={ipc} />);

    const input = (await screen.findByLabelText("Key from 1Password")) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "valid-key-damaged-db" } });
    fireEvent.submit(input.closest("form") as HTMLFormElement);

    expect(
      await screen.findByRole("heading", { level: 1, name: "Keeper cannot open the data" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/A required database is missing or damaged\./)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Check again" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Key from 1Password")).not.toBeInTheDocument();
  });

  it.each<[Exclude<UnlockScreenKind, "entry">, string, string, string]>([
    ["envelope_missing", "Recovery file needed", "Nothing was changed.", "Check again"],
    [
      "envelope_damaged",
      "Keeper could not check the key file",
      "Nothing was changed.",
      "Check again",
    ],
    [
      "envelope_older",
      "The key file is out of date",
      "This device has seen a newer key file.",
      "Check again",
    ],
    [
      "latch_differs",
      "The key file is out of date",
      "The key file does not match this device's record.",
      "Check again",
    ],
    [
      "other_version",
      "Keeper needs a newer version",
      "This key file was written by another version of keeper.",
      "Check again",
    ],
    ["bare_folder_not_empty", "Keeper cannot open the folder", "~/keeper", "Check again"],
    [
      "bare_folder_damaged",
      "Keeper cannot open the folder",
      "marker is missing or damaged",
      "Check again",
    ],
    [
      "folder_older",
      "The two copies do not match",
      "The encrypted folder is older than the data directory.",
      "Check again",
    ],
    [
      "directory_older",
      "The two copies do not match",
      "The data directory is older than the encrypted folder.",
      "Check again",
    ],
    [
      "pair_mismatch",
      "The two copies do not match",
      "Restore both parts together from the same backup",
      "Check again",
    ],
    [
      "store_damaged",
      "Keeper cannot open the data",
      "Keeper will not replace it with an empty one.",
      "Check again",
    ],
    [
      "mount_unavailable",
      "Keeper cannot open the folder",
      "Check that gocryptfs is installed and up to date",
      "Check again",
    ],
    [
      "no_session",
      "Keeper cannot start",
      "There is no active login session to unlock keeper in.",
      "Try again",
    ],
  ])("renders read-only diagnostic screen %s with no key input and wires retry", async (kind, heading, snippet, actionLabel) => {
    const retry = vi.fn(async (): Promise<UnlockStateVm> => ({ screen: kind, message: null }));
    const ipc = mockIpc({
      getState: vi.fn(async (): Promise<UnlockStateVm> => ({ screen: kind, message: null })),
      retry,
    });
    const { container } = render(<UnlockScreen ipc={ipc} />);

    expect(await screen.findByRole("heading", { level: 1, name: heading })).toBeInTheDocument();
    expect(container.textContent).toContain(snippet);
    expect(container.querySelectorAll("input")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: actionLabel }));
    await waitFor(() => expect(retry).toHaveBeenCalledTimes(1));
  });
});
