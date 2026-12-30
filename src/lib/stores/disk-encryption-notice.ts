/**
 * Mirror of Rust's one-shot unencrypted-disk notice (Story 8.2, E08-REQ-02).
 *
 * On desktops, Rust runs an unprivileged startup check in the background off
 * the path to the first window and publishes a notice only when keeper's data
 * directory lies on a disk confirmed not encrypted — once per unencrypted
 * episode, and again only if the disk later changes from encrypted back to
 * unencrypted. When Rust cannot tell, or on phones, it publishes `null`.
 *
 * {@link useDiskEncryptionNotice}, mounted once at the app root, subscribes:
 * a notice that settled before the webview attached arrives in the first
 * snapshot, and one that settles afterwards arrives live. Each distinct notice
 * id is announced once in a warning toast and held in
 * {@link diskEncryptionNoticeStore} so Notifications renders it too.
 */
import { useEffect } from "react";
import { toast } from "sonner";
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import {
  type DiskEncryptionNoticeVm,
  diskEncryptionSubscribe,
  diskEncryptionUnsubscribe,
} from "@/lib/ipc/client";

export interface DiskEncryptionNoticeState {
  notice: DiskEncryptionNoticeVm | null;
  shownId: string | null;
}

export const diskEncryptionNoticeStore = createStore<DiskEncryptionNoticeState>()(() => ({
  notice: null,
  shownId: null,
}));

/** Apply one snapshot/update from Rust, announcing each new notice id once in a toast. */
export function applyDiskEncryptionNotice(next: DiskEncryptionNoticeVm | null): void {
  const prev = diskEncryptionNoticeStore.getState();
  if (next !== null && next.id !== prev.shownId) {
    toast.warning(next.title, {
      id: next.id,
      description: next.detail,
      duration: Number.POSITIVE_INFINITY,
    });
    diskEncryptionNoticeStore.setState({ notice: next, shownId: next.id }, true);
    return;
  }
  diskEncryptionNoticeStore.setState({ notice: next, shownId: prev.shownId }, true);
}

/** Reset the mirror between tests. */
export function resetDiskEncryptionNoticeForTest(): void {
  diskEncryptionNoticeStore.setState({ notice: null, shownId: null }, true);
}

/** Mirror Rust's startup disk-encryption notice for as long as the app is mounted. */
export function useDiskEncryptionNotice(): void {
  useEffect(() => {
    let stopped = false;
    let subscription: string | undefined;
    void diskEncryptionSubscribe((notice) => {
      if (!stopped) {
        applyDiskEncryptionNotice(notice);
      }
    })
      .then((id) => {
        if (stopped) {
          void diskEncryptionUnsubscribe(id).catch(logFailure("diskEncryption.unsubscribe"));
        } else {
          subscription = id;
        }
      })
      .catch(logFailure("diskEncryption.subscribe"));
    return () => {
      stopped = true;
      if (subscription !== undefined) {
        void diskEncryptionUnsubscribe(subscription).catch(
          logFailure("diskEncryption.unsubscribe"),
        );
      }
    };
  }, []);
}
