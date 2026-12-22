/**
 * The one subscription to the Rust-computed merged inbox (FR-18, AD-8/9/20), mounted by the shell.
 *
 * Rust keeps one inbox subscription at a time, and whatever is on screen reads the mirrored stores:
 * the chat list, the unread jump, and the river map's Messages flag (epic-journey-places, JP/AD-8).
 * It was the chat list's own until then, so every view that is not the chat list — River first —
 * stood on the rooms as they were when the person left them.
 *
 * It re-subscribes whenever the set of signed-in accounts changes (an account added or signed out),
 * so the merged windows always cover exactly the live accounts. On cleanup — including React 19
 * StrictMode's double-mount — the backend task is stopped, and a late batch after it changes nothing.
 * What the chat list has to say of the stream (loading, refused) is {@link inboxStreamStore}.
 */
import { useEffect } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import {
  type InboxBatch,
  type NetworksSnapshot,
  type SpacesSnapshot,
  setNetworkFilter,
  setSpaceFilter,
  subscribeInbox,
  unsubscribeInbox,
} from "@/lib/ipc/client";
import { accountsStore, useAccountsStore } from "@/lib/stores/accounts";
import { archiveRoomsStore } from "@/lib/stores/archive-rooms";
import { favoritesRoomsStore } from "@/lib/stores/favorites-rooms";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { networksStore } from "@/lib/stores/networks";
import { pinsRoomsStore } from "@/lib/stores/pins-rooms";
import { roomsStore } from "@/lib/stores/rooms";
import { spacesStore } from "@/lib/stores/spaces";

export interface InboxStreamState {
  /** Rust refused the last start. */
  errored: boolean;
  /** When Rust answered the start; the rooms may still be on their way. */
  startedAtMs: number | null;
  /**
   * Whether each window has delivered since the last start. The Inbox and Archive stream on
   * independent channels, so gating one view's skeleton on the *other* view's arrival would flash a
   * premature empty state.
   */
  loadedInbox: boolean;
  loadedArchive: boolean;
  /** One more is one more start ({@link askInboxAgain}). */
  attempt: number;
}

const NOT_STARTED = {
  errored: false,
  startedAtMs: null,
  loadedInbox: false,
  loadedArchive: false,
};
/** An account that has shown no room this long after the start was left out of it, or has none. */
const SILENT_AFTER_MS = 10_000;

export const inboxStreamStore = createStore<InboxStreamState>()(() => ({
  ...NOT_STARTED,
  attempt: 0,
}));

export function useInboxStream<T>(selector: (state: InboxStreamState) => T): T {
  return useStore(inboxStreamStore, selector);
}

/**
 * Whether an account has no room in any window. Rust skips an account that could not start (its
 * keychain was locked) and keeps the others going, so it says nothing but this. A filter hides rooms
 * too, and then nothing is known.
 */
function anAccountIsSilent(): boolean {
  if (spacesStore.getState().activeSpace !== null || networksStore.getState().activeNetwork) {
    return false;
  }
  const heard = new Set(
    [roomsStore, archiveRoomsStore, pinsRoomsStore, favoritesRoomsStore].flatMap((store) =>
      store.getState().rooms.map((room) => room.accountId),
    ),
  );
  return accountsStore.getState().accounts.some(({ accountId }) => !heard.has(accountId));
}

/**
 * Start the stream again where the last start was refused or left an account out; nothing where all
 * is well. The chat list does it when it opens: going there is how a person tries again.
 */
export function askInboxAgain(): void {
  const { errored, startedAtMs, attempt } = inboxStreamStore.getState();
  const settled = startedAtMs !== null && Date.now() - startedAtMs >= SILENT_AFTER_MS;
  if (errored || (settled && anAccountIsSilent())) {
    inboxStreamStore.setState({ attempt: attempt + 1 });
  }
}

/** Mounted once, by the shell. */
export function useInboxSubscription(): void {
  // A device whose home hides Chats hears nothing of them, as when only the list subscribed: the
  // dock would count what no view shows.
  const hidden = useHiddenViews();
  const shown = !hidden.includes("inbox") || !hidden.includes("archive");
  // Key the subscription on the set of account ids: an add/sign-out re-subscribes the merged inbox
  // so it covers exactly the live accounts.
  const accountKey = useAccountsStore((s) =>
    shown
      ? s.accounts
          .map((a) => a.accountId)
          .sort()
          .join(",")
      : "",
  );
  const attempt = useInboxStream((s) => s.attempt);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` is the ask to start again, not read in the body.
  useEffect(() => {
    if (accountKey.length === 0) {
      // No signed-in accounts, or none shown: clear the Space and Network lists *and* their
      // selections (a full sign-out has nothing to filter to).
      spacesStore.getState().clear();
      networksStore.getState().clear();
      return;
    }

    const stream = inboxStreamStore.setState;
    stream(NOT_STARTED);
    // Establish clean state at mount so the newest mount always wins; clearing
    // in cleanup instead would race the next mount.
    roomsStore.getState().clear();
    archiveRoomsStore.getState().clear();
    pinsRoomsStore.getState().clear();
    favoritesRoomsStore.getState().clear();
    // The Space list is replaced wholesale by each snapshot, so reset only the
    // list here; the active Space *selection* is preserved across an account-set
    // re-subscribe so the Rust filter can be re-applied below (survive resubscribe).
    spacesStore.getState().applySnapshot({ spaces: [] });
    // Same for the Network list (Story 4.6): reset only the list; the active Network
    // *selection* is preserved across an account-set re-subscribe so the Rust filter
    // can be re-applied below.
    networksStore.getState().applySnapshot({ networks: [] });
    // Capture the carried-over selections (from before this run) so we can re-apply
    // the Rust-side filters once the new subscription is live.
    const carriedSpace = spacesStore.getState().activeSpace;
    const carriedNetwork = networksStore.getState().activeNetwork;
    let subscriptionId: number | null = null;
    let cancelled = false;

    // Gate all sinks so they no-op after cleanup (post-unmount / StrictMode late
    // batches never mutate the stores). Each window marks itself loaded when its
    // own channel first delivers.
    const onInbox = (b: InboxBatch) => {
      if (!cancelled) {
        roomsStore.getState().applyBatch(b);
        stream({ loadedInbox: true });
      }
    };
    const onArchive = (b: InboxBatch) => {
      if (!cancelled) {
        archiveRoomsStore.getState().applyBatch(b);
        stream({ loadedArchive: true });
      }
    };
    const onPins = (b: InboxBatch) => {
      if (!cancelled) {
        pinsRoomsStore.getState().applyBatch(b);
      }
    };
    const onFavourites = (b: InboxBatch) => {
      if (!cancelled) {
        favoritesRoomsStore.getState().applyBatch(b);
      }
    };
    const onSpaces = (snapshot: SpacesSnapshot) => {
      if (!cancelled) {
        spacesStore.getState().applySnapshot(snapshot);
        // Reconcile a stale selection: if the active Space is no longer in the
        // streamed list (its owner account signed out, or the user left the
        // Space), clear the selection and the Rust filter — otherwise the merger
        // stays filtered on a `(account, space)` with no members and empties every
        // window indefinitely while the chip shows a now-nameless Space.
        const sel = spacesStore.getState().activeSpace;
        if (
          sel !== null &&
          !snapshot.spaces.some((s) => s.accountId === sel.accountId && s.spaceId === sel.spaceId)
        ) {
          spacesStore.getState().setActiveSpace(null);
          void setSpaceFilter(null, null).catch(logFailure("inbox.clearSpaceFilter"));
        }
      }
    };
    const onNetworks = (snapshot: NetworksSnapshot) => {
      if (!cancelled) {
        networksStore.getState().applySnapshot(snapshot);
        // Reconcile a stale selection (Story 4.6): if the active Network is no longer
        // in the streamed list (its last bridged room left, or an owner account
        // signed out), clear the selection and the Rust filter — otherwise the merger
        // stays filtered on a Network with no rooms and empties every window
        // indefinitely while the chip shows a now-absent Network.
        const sel = networksStore.getState().activeNetwork;
        if (sel !== null && !snapshot.networks.some((n) => n.name === sel)) {
          networksStore.getState().setActiveNetwork(null);
          void setNetworkFilter(null).catch(logFailure("inbox.clearNetworkFilter"));
        }
      }
    };
    subscribeInbox(onInbox, onArchive, onPins, onFavourites, onSpaces, onNetworks)
      .then((id) => {
        if (cancelled) {
          // Unmounted before the id resolved — tear down immediately.
          void unsubscribeInbox(id);
          return;
        }
        subscriptionId = id;
        stream({ startedAtMs: Date.now() });
        // Re-apply the ephemeral Space filter after a (re)subscribe so it survives
        // an account-set re-subscribe (Story 4.5). The Rust merger starts each new
        // subscription unfiltered, so a carried-over selection must be re-poked.
        if (carriedSpace !== null) {
          void setSpaceFilter(carriedSpace.accountId, carriedSpace.spaceId).catch(
            logFailure("inbox.reapplySpaceFilter"),
          );
        }
        // Re-apply the ephemeral Network filter too (Story 4.6): the Rust merger
        // starts each new subscription unfiltered, so a carried-over selection must
        // be re-poked (survive resubscribe, compose AND with the Space filter).
        if (carriedNetwork !== null) {
          void setNetworkFilter(carriedNetwork).catch(logFailure("inbox.reapplyNetworkFilter"));
        }
      })
      .catch((raw: unknown) => {
        logFailure("inbox.subscribe")(raw);
        if (!cancelled) {
          stream({ errored: true });
        }
      });

    return () => {
      cancelled = true;
      stream(NOT_STARTED);
      // Clear the mirrored Space + Network lists on unsubscribe; the selections are
      // kept so a re-subscribe can re-apply the filters (cleared fully only on full
      // sign-out via the stores' own `clear`, when there are no accounts).
      spacesStore.getState().applySnapshot({ spaces: [] });
      networksStore.getState().applySnapshot({ networks: [] });
      if (subscriptionId !== null) {
        void unsubscribeInbox(subscriptionId);
      }
    };
  }, [accountKey, attempt]);
}
