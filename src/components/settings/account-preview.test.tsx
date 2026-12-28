import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", () => ({
  accountPreview: vi.fn(),
  accountPreviewSet: vi.fn(),
}));

import {
  ACCOUNT_PREVIEW_AGAIN,
  ACCOUNT_PREVIEW_CHANGES,
  ACCOUNT_PREVIEW_DRIVES,
  ACCOUNT_PREVIEW_LOST,
  ACCOUNT_PREVIEW_NO_CHANGES,
  ACCOUNT_PREVIEW_SWITCH_ID,
  ACCOUNT_PREVIEW_TITLE,
  AccountPreview,
} from "@/components/settings/account-preview";
import type { AccountPreviewVm } from "@/lib/ipc/client";
import { accountPreview, accountPreviewSet } from "@/lib/ipc/client";

const read = vi.mocked(accountPreview);
const say = vi.mocked(accountPreviewSet);

const OFF: AccountPreviewVm = {
  on: false,
  note: "It changes no setting.",
  problem: null,
  waits: null,
  changes: [],
  same: [],
  apart: null,
  drives: [],
};

const ON: AccountPreviewVm = {
  ...OFF,
  on: true,
  changes: [
    {
      id: "a",
      name: "Do not disturb",
      now: "Off",
      account: "On",
      change: "Would change to On.",
      lost: true,
    },
    {
      id: "b",
      name: "Rows a folded list shows",
      now: "5",
      account: "12",
      change: "They differ. You would be asked which one to keep.",
      lost: false,
    },
  ],
  same: [
    {
      id: "c",
      name: "Update keeper by itself",
      now: "On",
      account: "On",
      change: "Stays as it is.",
      lost: false,
    },
  ],
  apart: "Model providers are not compared here.",
  drives: [
    {
      drive: "notes",
      now: "Transcribes",
      account: "Only this device",
      change: "Stays as it is.",
    },
  ],
};

const WAITING: AccountPreviewVm = { ...OFF, on: true, waits: "It has not come yet." };
const REFUSED = {
  code: "internal",
  message: "Wait for sign-in to finish and try again.",
  accountId: null,
  retriable: true,
};

const show = (since = "1", reaches = true) => <AccountPreview since={since} reaches={reaches} />;
const theSwitch = () => screen.findByRole("switch", { name: ACCOUNT_PREVIEW_TITLE });
const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
/** jsdom lays nothing out: whether the section can be seen is said here. */
const seen = (yes: boolean) =>
  vi
    .spyOn(HTMLElement.prototype, "getClientRects")
    .mockReturnValue((yes ? [new DOMRect()] : []) as unknown as DOMRectList);

beforeEach(() => {
  read.mockResolvedValue(OFF);
  say.mockResolvedValue(ON);
});

afterEach(() => {
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("AccountPreview", () => {
  it("asks nothing of the account and says what the switch does until a person presses it", async () => {
    render(show());
    const button = await theSwitch();
    expect(button).toHaveAttribute("id", ACCOUNT_PREVIEW_SWITCH_ID);
    expect(button).not.toBeChecked();
    expect(button).toHaveAccessibleDescription(OFF.note);
    expect(say).not.toHaveBeenCalled();
    expect(screen.queryByRole("list")).toBeNull();

    fireEvent.click(button);
    expect(say).toHaveBeenCalledExactlyOnceWith(true);
    await waitFor(() => expect(button).toBeChecked());
    expect(screen.getByRole("list", { name: ACCOUNT_PREVIEW_CHANGES })).toBeVisible();
  });

  it("takes everything of the account out of sight when it is turned off", async () => {
    read.mockResolvedValue(ON);
    say.mockResolvedValue(OFF);
    render(show());
    fireEvent.click(await theSwitch());
    expect(say).toHaveBeenCalledExactlyOnceWith(false);
    await waitFor(() => expect(screen.queryByRole("list")).toBeNull());
    expect(await theSwitch()).not.toBeChecked();
  });

  it("shows both values and what would become of them, and marks what would be lost", async () => {
    read.mockResolvedValue(ON);
    render(show());
    const changes = await screen.findByRole("list", { name: ACCOUNT_PREVIEW_CHANGES });
    const [first, second] = within(changes).getAllByRole("listitem");
    expect(within(first).getByText("Do not disturb")).toBeVisible();
    expect(within(first).getByText(ACCOUNT_PREVIEW_LOST)).toBeVisible();
    const sides = within(first).getAllByRole("definition");
    expect(sides.map((side) => side.textContent)).toEqual(["Off", "On"]);
    expect(within(first).getByText("Would change to On.")).toBeVisible();
    expect(within(second).queryByText(ACCOUNT_PREVIEW_LOST)).toBeNull();
    expect(screen.getByText("Model providers are not compared here.")).toBeVisible();
    const drives = screen.getByRole("region", { name: ACCOUNT_PREVIEW_DRIVES });
    expect(within(drives).getByText("Drive: notes")).toBeVisible();
  });

  it("folds what stays as it is under how many there are", async () => {
    read.mockResolvedValue(ON);
    render(show());
    expect(await screen.findByText("1 setting stays as it is")).toBeVisible();
    expect(screen.queryByText("Update keeper by itself")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /stays as it is/ }));
    expect(screen.getByText("Update keeper by itself")).toBeVisible();
  });

  it("says that nothing differs", async () => {
    read.mockResolvedValue({ ...ON, changes: [] });
    render(show());
    expect(await screen.findByText(ACCOUNT_PREVIEW_NO_CHANGES)).toBeVisible();
  });

  it("reads again after each sync of the account", async () => {
    read.mockResolvedValue(ON);
    const { rerender } = render(show("1"));
    await screen.findByText("Do not disturb");
    read.mockResolvedValue({ ...ON, changes: [] });
    rerender(show("2"));
    expect(await screen.findByText(ACCOUNT_PREVIEW_NO_CHANGES)).toBeVisible();
  });

  it("looks again while the account has not answered, soon and then seldom, and stops once it has", async () => {
    vi.useFakeTimers();
    seen(true);
    read.mockResolvedValue(WAITING);
    render(show());
    await wait(0);
    expect(screen.getByText("It has not come yet.")).toBeVisible();
    for (let look = 0; look < 5; look++) await wait(3_000);
    expect(read).toHaveBeenCalledTimes(6);
    await wait(29_000);
    expect(read).toHaveBeenCalledTimes(6);
    read.mockResolvedValue(ON);
    await wait(1_000);
    expect(screen.queryByText("It has not come yet.")).toBeNull();
    await wait(120_000);
    expect(read).toHaveBeenCalledTimes(7);
  });

  it("starts no second look before the first is answered", async () => {
    vi.useFakeTimers();
    seen(true);
    read.mockResolvedValueOnce(WAITING).mockReturnValue(new Promise(() => {}));
    render(show());
    await wait(0);
    await wait(60_000);
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("asks nothing while it is out of sight, or while no server could answer", async () => {
    vi.useFakeTimers();
    const sight = seen(false);
    read.mockResolvedValue(WAITING);
    const { rerender } = render(show());
    await wait(60_000);
    expect(read).toHaveBeenCalledTimes(1);
    sight.mockReturnValue([new DOMRect()] as unknown as DOMRectList);
    await wait(3_000);
    expect(read).toHaveBeenCalledTimes(2);
    rerender(show("1", false));
    await wait(60_000);
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("looks again after a read that failed, by itself and at a person's press", async () => {
    vi.useFakeTimers();
    seen(true);
    read.mockRejectedValue(REFUSED);
    render(show("1", false));
    await wait(0);
    expect(screen.getByRole("alert")).toHaveTextContent(REFUSED.message);
    await wait(3_000);
    expect(read).toHaveBeenCalledTimes(2);
    const button = screen.getByRole("button", { name: ACCOUNT_PREVIEW_AGAIN });
    fireEvent.click(button);
    expect(button).toBeDisabled();
    await wait(0);
    expect(button).toBeEnabled();
    expect(read).toHaveBeenCalledTimes(3);
    read.mockResolvedValue(OFF);
    await wait(3_000);
    expect(screen.getByRole("switch", { name: ACCOUNT_PREVIEW_TITLE })).not.toBeChecked();
    expect(screen.queryByRole("button", { name: ACCOUNT_PREVIEW_AGAIN })).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    await wait(120_000);
    expect(read).toHaveBeenCalledTimes(4);
  });

  it("shows what is kept, and why, when a press was refused", async () => {
    say.mockResolvedValue({ ...OFF, problem: REFUSED.message });
    render(show());
    const button = await theSwitch();
    fireEvent.click(button);
    expect(await screen.findByRole("alert")).toHaveTextContent(REFUSED.message);
    expect(button).not.toBeChecked();
    expect(button).toBeEnabled();
  });

  it("asks what is kept when a press was not answered, and shows nothing it does not know", async () => {
    read.mockResolvedValueOnce(ON);
    say.mockRejectedValue(REFUSED);
    render(show());
    fireEvent.click(await theSwitch());
    await waitFor(() => expect(read).toHaveBeenCalledTimes(2));
    expect(await theSwitch()).not.toBeChecked();
    expect(screen.queryByRole("list")).toBeNull();

    read.mockRejectedValue(REFUSED);
    fireEvent.click(await theSwitch());
    expect(await screen.findByRole("alert")).toHaveTextContent(REFUSED.message);
    expect(screen.queryByRole("switch")).toBeNull();
  });
});
