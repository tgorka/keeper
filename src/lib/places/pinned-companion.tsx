/**
 * The pinned companion conversation's own stone on the river map (Story 2.3,
 * CV/AD-5, C2-REQ-06..08).
 *
 * Loaded lazily after the map draws (`laterFeed`, `AFTER_MAP`) so it adds zero
 * weight to the map's initial chunk. Its title is always the setting's own
 * label (never hardcoded). Pressing its main act or row opens the pinned
 * conversation via `companion_open_pinned` and surfaces any refusal (unpaired
 * link, asleep machine, companion off or not running) directly on the stone.
 */
import { useEffect, useMemo } from "react";
import { toast } from "sonner";
import type { PlaceReading, PlaceVm } from "@/components/graph-journey/places/contract";
import { isFresh, isNamed } from "@/lib/conversation-key";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { plain } from "@/lib/people/people";
import { useCompanion } from "@/lib/stores/companion";
import { openPinnedConversation, usePinnedCompanion } from "@/lib/stores/pinned-companion";
import { PINNED_COMPANION_SIGN } from "./later";
import { leadTo } from "./leads";
import { publishPlace } from "./published";

const ID = PINNED_COMPANION_SIGN.id;

export interface PinnedPlaceGo {
  open(): Promise<string | null>;
  settings(): null;
}

export interface PinnedPlaceState {
  pinned: PinnedConversationVm | null;
  status: CompanionStatusVm | null;
  /** Its row on the companion's active shelf, on the machine it was pinned on, when loaded. */
  row: ThreadRowVm | null;
  go: PinnedPlaceGo;
}

function readingOf(
  pinned: PinnedConversationVm,
  status: CompanionStatusVm | null,
  row: ThreadRowVm | null,
): PlaceReading {
  if (status !== null && !status.enabled) {
    return { tone: "quiet", text: "Companion off", icon: "clock" };
  }
  if (status !== null && !status.connected) {
    return { tone: "quiet", text: "Not connected", icon: "clock" };
  }
  // How it was when its machine last answered is not how it is.
  if (row !== null && isFresh(row)) {
    if (row.state === "needs_you") {
      return { tone: "warn", text: "Needs you", icon: "agent", onlyFresh: true };
    }
    if (row.state === "working") {
      return { tone: "live", text: "Working", icon: "agent", onlyFresh: true };
    }
    if (row.state === "failed") {
      return { tone: "warn", text: "Failed", icon: "agent" };
    }
  }
  return {
    tone: "quiet",
    text: pinned.environmentId !== null ? "Linked" : "Ready",
    icon: "pin",
  };
}

/** Pure VM for the pinned conversation's stone; `null` when nothing is pinned. */
export function pinnedCompanionVm(state: PinnedPlaceState): PlaceVm | null {
  const { pinned, status, row, go } = state;
  if (pinned === null) return null;
  const label = plain(pinned.label);
  const title = plain(row?.title ?? "").trim();
  const detail = [
    title !== "" && title !== label ? title : null,
    pinned.environmentId !== null ? `Linked (${pinned.environmentId})` : "This device",
  ]
    .filter(Boolean)
    .join(" · ");

  return {
    ...PINNED_COMPANION_SIGN,
    title: label,
    folders: [],
    reading: readingOf(pinned, status, row),
    face: {
      lead: status !== null && (!status.enabled || !status.connected) ? status.sentence : null,
      acts: [
        {
          id: "open",
          label: `Open ${label}`,
          icon: "agent",
          main: true,
          run: go.open,
        },
        {
          id: "settings",
          label: "Change in Settings",
          icon: "gear",
          run: go.settings,
        },
      ],
      rows: [
        {
          id: `pinned:${pinned.threadId}`,
          title: label,
          detail,
          icon: "pin",
          atMs: row?.updatedAtMs,
          target: {
            to: "elsewhere",
            run: () => {
              void go.open().then((refusal) => {
                if (refusal !== null) toast.error(refusal);
              });
            },
          },
          acts: [
            {
              id: "open",
              label: "Open",
              icon: "agent",
              run: go.open,
            },
          ],
        },
      ],
      links: [],
      empty: `Open ${label} in the companion window.`,
    },
    ties: [],
  };
}

const go: PinnedPlaceGo = {
  open: () => openPinnedConversation(),
  settings() {
    const lead = leadTo({ to: "section", section: "companion" });
    if (lead.to === "elsewhere") lead.run();
    return null;
  },
};

export function PinnedCompanionPlace() {
  const pinned = usePinnedCompanion((s) => s.pinned);
  const status = useCompanion((s) => s.status);
  const active = useCompanion((s) => s.active);

  const row = useMemo(() => {
    if (pinned === null || active === null) return null;
    return active.rows.find((candidate) => isNamed(candidate, pinned)) ?? null;
  }, [pinned, active]);

  const vm = useMemo(() => pinnedCompanionVm({ pinned, status, row, go }), [pinned, status, row]);

  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
