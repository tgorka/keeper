import { useEffect, useRef } from "react";
import { toast } from "sonner";
import { logFailure } from "@/lib/failure";
import { agentSessionDefault, type StartView, uiStartViewGet } from "@/lib/ipc/client";
import { COMPANION_PLACE_ID, requestRiverPlace } from "@/lib/places/requested-place";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import {
  capabilitiesStore,
  useCapabilitiesStore,
  useIsReducedCapabilityPlatform,
} from "@/lib/stores/capabilities";
import { useDefaultAgentStore } from "@/lib/stores/default-agent";
import { hiddenViews, homeSettled } from "@/lib/stores/home";
import { usePlatformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import { syncErrorMessage } from "@/lib/stores/sync";

const logStartView = logFailure("launch.startView");

function isViewPresent(id: string): boolean {
  return presentViews(
    shellRegistryStore.getState().registry,
    capabilitiesStore.getState(),
    hiddenViews(),
  ).some((entry) => entry.id === id);
}

/**
 * Launch-view rule (epic-open-and-read, C1-REQ-08, C1-REQ-10): on desktops a new install and an
 * existing one without a choice start on the river (`journey`), replacing the former launch into
 * Agents. Yields whenever the person has already moved before the view becomes ready (including
 * while waiting for `journey` to join the shell registry after domains bind).
 */
export function useLaunchIntoAgents(): void {
  const ready = useCapabilitiesStore((s) => s.hydrated);
  const phone = useIsReducedCapabilityPlatform();
  const tablet = usePlatformStore((s) => s.tablet);
  const navRestore = useDefaultAgentStore((s) => s.navRestore);
  const asked = useRef(false);
  const moved = useRef(false);
  const applying = useRef(false);

  useEffect(() => {
    const offView = primaryViewStore.subscribe((state, previous) => {
      // keeper leaving a view this device's home hides (`home.ts`) is not the person moving.
      const left = hiddenViews().includes(previous.view);
      if (state.view !== previous.view && !left && !applying.current) moved.current = true;
    });
    const offRoom = roomsStore.subscribe((state, previous) => {
      if (state.selected !== previous.selected && !applying.current) moved.current = true;
    });
    const offSession = agentSessionsStore.subscribe((state, previous) => {
      if (state.selected !== previous.selected && !applying.current) moved.current = true;
    });
    return () => {
      offView();
      offRoom();
      offSession();
    };
  }, []);

  useEffect(() => {
    if (asked.current || !ready || (phone && navRestore === "pending")) return;
    asked.current = true;
    if (moved.current || (phone && navRestore === "restored")) return;

    let cancelled = false;
    // Whether the start is over: the view was opened, or there is nothing left to open.
    let over = false;
    let offRegistry: (() => void) | null = null;

    const applyView = (view: StartView | "sessions") => {
      if (cancelled || moved.current) return;
      if (view === "journey" || view === "sessions") {
        if (view === "sessions") {
          requestRiverPlace(COMPANION_PLACE_ID);
        }
        // A phone starts as it did; a computer and a tablet on the river (C1-REQ-08, D-116).
        over = true;
        if ((phone && !tablet) || hiddenViews().includes(RIVER_VIEW)) return;
        const landOnRiver = () => {
          if (cancelled || moved.current || hiddenViews().includes(RIVER_VIEW)) return true;
          if (!isViewPresent(RIVER_VIEW)) return false;
          applying.current = true;
          roomsStore.getState().selectRoom(null);
          primaryViewStore.getState().setView(RIVER_VIEW);
          applying.current = false;
          return true;
        };
        over = landOnRiver();
        if (!over) {
          offRegistry = shellRegistryStore.subscribe(() => {
            if (landOnRiver()) {
              over = true;
              offRegistry?.();
              offRegistry = null;
            }
          });
        }
        return;
      }

      over = true;
      if (view === "agents") {
        // Explicit `ui.start_view = "agents"` opens the default agent session.
        void agentSessionDefault()
          .then((vm) => {
            if (cancelled || moved.current || vm === null || hiddenViews().includes("agents")) {
              return;
            }
            applying.current = true;
            roomsStore.getState().selectRoom(null);
            primaryViewStore.getState().setView("agents");
            if (vm.database !== null && vm.sessionId !== null) {
              agentSessionsStore
                .getState()
                .select({ database: vm.database, sessionId: vm.sessionId });
            } else {
              agentSessionsStore.setState({ selected: null, newSession: vm });
            }
            applying.current = false;
          })
          .catch((raw: unknown) =>
            toast.error(syncErrorMessage(raw, "keeper could not open your default agent.")),
          );
        return;
      }

      if (view === "home") {
        if (hiddenViews().includes("home") || !isViewPresent("home")) return;
        applying.current = true;
        roomsStore.getState().selectRoom(null);
        primaryViewStore.getState().setView("home");
        applying.current = false;
        return;
      }

      // `"inbox"`: default fallback view, nothing to switch away from unless not on inbox.
      if (!hiddenViews().includes("inbox") && primaryViewStore.getState().view !== "inbox") {
        applying.current = true;
        primaryViewStore.getState().setView("inbox");
        applying.current = false;
      }
    };

    const readStartView = uiStartViewGet().catch((raw: unknown): StartView => {
      logStartView(raw);
      return "journey";
    });

    void Promise.all([readStartView, homeSettled()]).then(([view]) => {
      applyView(view);
    });

    return () => {
      cancelled = true;
      offRegistry?.();
      // What it waits on changed before anything was opened: the next run asks again.
      if (!over) asked.current = false;
    };
  }, [ready, phone, tablet, navRestore]);
}
