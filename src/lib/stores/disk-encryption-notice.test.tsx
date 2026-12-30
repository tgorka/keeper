import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";
import type { DiskEncryptionNoticeVm } from "@/lib/ipc/client";

let send: ((notice: DiskEncryptionNoticeVm | null) => void) | null = null;
let initial: DiskEncryptionNoticeVm | null = null;

const mockSubscribe = vi.hoisted(() => vi.fn());
const mockUnsubscribe = vi.hoisted(() => vi.fn(async () => undefined));

vi.mock("@/lib/ipc/client", () => ({
  diskEncryptionSubscribe: mockSubscribe,
  diskEncryptionUnsubscribe: mockUnsubscribe,
  frontendErrorReport: vi.fn(async () => undefined),
}));

vi.mock("sonner", () => ({ toast: { warning: vi.fn() } }));

import { toast } from "sonner";
import {
  diskEncryptionNoticeStore,
  resetDiskEncryptionNoticeForTest,
  useDiskEncryptionNotice,
} from "@/lib/stores/disk-encryption-notice";

const UNENCRYPTED_V1: DiskEncryptionNoticeVm = {
  id: "disk-encryption:1",
  title: "This disk is not encrypted",
  detail:
    "Your keeper data directory is on an unencrypted disk. Turn on LUKS disk encryption to protect your files at rest.",
};

const UNENCRYPTED_V2: DiskEncryptionNoticeVm = {
  id: "disk-encryption:2",
  title: "This disk is not encrypted",
  detail:
    "Your keeper data directory is on an unencrypted disk. Turn on LUKS disk encryption to protect your files at rest.",
};

function Harness() {
  useDiskEncryptionNotice();
  const notice = useStore(diskEncryptionNoticeStore, (state) => state.notice);
  return (
    <>
      <p data-testid="title">{notice?.title ?? ""}</p>
      <p data-testid="detail">{notice?.detail ?? ""}</p>
    </>
  );
}

beforeEach(() => {
  initial = null;
  send = null;
  resetDiskEncryptionNoticeForTest();
  mockUnsubscribe.mockReset().mockResolvedValue(undefined);
  mockSubscribe
    .mockReset()
    .mockImplementation(async (onNotice: (notice: DiskEncryptionNoticeVm | null) => void) => {
      send = onNotice;
      onNotice(initial);
      return "disk-sub-1";
    });
});

afterEach(() => {
  send = null;
  resetDiskEncryptionNoticeForTest();
  vi.clearAllMocks();
});

describe("the mirror of Rust's startup disk-encryption notice (E08-REQ-02)", () => {
  it("stays silent when Rust answers null (encrypted, cannot tell, phone, or already shown)", async () => {
    const { unmount } = render(<Harness />);
    await vi.waitFor(() => expect(send).not.toBeNull());

    expect(screen.getByTestId("title")).toHaveTextContent(/^$/);
    expect(screen.getByTestId("detail")).toHaveTextContent(/^$/);
    expect(toast.warning).not.toHaveBeenCalled();

    unmount();
    expect(mockUnsubscribe).toHaveBeenCalledWith("disk-sub-1");
  });

  it("announces an unencrypted disk once when the probe settled before mount", async () => {
    initial = UNENCRYPTED_V1;
    const { unmount } = render(<Harness />);
    await vi.waitFor(() => expect(send).not.toBeNull());

    expect(screen.getByTestId("title")).toHaveTextContent(UNENCRYPTED_V1.title);
    expect(screen.getByTestId("detail")).toHaveTextContent(UNENCRYPTED_V1.detail);
    expect(toast.warning).toHaveBeenCalledTimes(1);
    expect(toast.warning).toHaveBeenCalledWith(UNENCRYPTED_V1.title, {
      id: UNENCRYPTED_V1.id,
      description: UNENCRYPTED_V1.detail,
      duration: Number.POSITIVE_INFINITY,
    });

    // Re-delivering the same notice id does not toast a second time.
    act(() => send?.(UNENCRYPTED_V1));
    expect(toast.warning).toHaveBeenCalledTimes(1);

    unmount();
    expect(mockUnsubscribe).toHaveBeenCalledWith("disk-sub-1");
  });

  it("announces once when the background probe finishes after mount, stays quiet on restart, and warns again on a new episode", async () => {
    const first = render(<Harness />);
    await vi.waitFor(() => expect(send).not.toBeNull());
    expect(toast.warning).not.toHaveBeenCalled();

    // Background probe finishes off the path to the first window.
    act(() => send?.(UNENCRYPTED_V1));
    expect(screen.getByTestId("title")).toHaveTextContent(UNENCRYPTED_V1.title);
    expect(toast.warning).toHaveBeenCalledTimes(1);

    // Duplicate delivery of the same generation does not repeat the toast.
    act(() => send?.(UNENCRYPTED_V1));
    expect(toast.warning).toHaveBeenCalledTimes(1);
    first.unmount();

    // Next start (restart): Rust persisted the one-shot marker and delivers null.
    initial = null;
    const restarted = render(<Harness />);
    await vi.waitFor(() => expect(send).not.toBeNull());
    expect(screen.getByTestId("title")).toHaveTextContent(/^$/);
    expect(toast.warning).toHaveBeenCalledTimes(1);

    // If the disk later changed from encrypted back to unencrypted, Rust assigns a new id.
    act(() => send?.(UNENCRYPTED_V2));
    expect(screen.getByTestId("title")).toHaveTextContent(UNENCRYPTED_V2.title);
    expect(toast.warning).toHaveBeenCalledTimes(2);
    expect(toast.warning).toHaveBeenLastCalledWith(UNENCRYPTED_V2.title, {
      id: UNENCRYPTED_V2.id,
      description: UNENCRYPTED_V2.detail,
      duration: Number.POSITIVE_INFINITY,
    });

    restarted.unmount();
  });

  it("unsubscribes cleanly if unmounted before the subscribe promise resolves", async () => {
    let resolveSub: ((id: string) => void) | null = null;
    mockSubscribe.mockImplementationOnce(
      () =>
        new Promise<string>((resolve) => {
          resolveSub = resolve;
        }),
    );

    const { unmount } = render(<Harness />);
    unmount();

    await act(async () => {
      resolveSub?.("late-sub-id");
    });

    expect(mockUnsubscribe).toHaveBeenCalledWith("late-sub-id");
  });
});
