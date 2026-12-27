/**
 * Lazy-loaded inline body for the Settings stone on the River map (all-in-river Epic 2, Story 2.1).
 *
 * Renders a category's `"stone"` sections through the exact same `SETTINGS_SECTIONS` bindings as
 * `SettingsBody` (same live controls, IPC, file-controlled badges, confirmations, and this-device
 * notes), plus a read-only version and update status summary for `Updates & about`. Wrapped with
 * `.dark`, `.room-river`, and `.settings-stone-body` so every control is legible on the rock face
 * in both Light and Dark themes.
 *
 * Loaded ONLY through dynamic `import()` from `src/lib/places/settings.tsx` so zero Settings UI
 * components enter `journey lazy JS`.
 */
import "./settings-stone-body.css";
import { getVersion } from "@tauri-apps/api/app";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { selfRestartNote, updateStatusSentence } from "@/components/settings/about-section";
import { type SettingsScope, settingsSectionSlot } from "@/lib/contributions/settings";
import { logFailure } from "@/lib/failure";
import { goToRootView } from "@/lib/go-to-view";
import { buildCommit } from "@/lib/ipc/client";
import {
  DEVICE_FILE_TITLE,
  DEVICE_ONLY_TITLE,
  type DeviceNoteKind,
  kindOf,
} from "@/lib/settings-device-notes";
import { categoryHasStoneSummary, stoneSectionsOf } from "@/lib/settings-surface";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { usePlatformStore } from "@/lib/stores/platform";
import { settingsCategories, useShellRegistry } from "@/lib/stores/shell-registry";
import { useUpdateStore } from "@/lib/stores/update";

const NOTE_KINDS: readonly { kind: DeviceNoteKind; title: string }[] = [
  { kind: "account", title: DEVICE_FILE_TITLE },
  { kind: "device", title: DEVICE_ONLY_TITLE },
];

/**
 * Read-only version and update status summary rendered inline on the `Updates & about` stone
 * category (`design.md` § Section assignments). Checking, downloading, installing, restarting,
 * logs, and egress stay in the full `About` section inside the Settings room.
 */
function UpdateStatusSummary() {
  const inAppUpdater = useCapabilitiesStore((s) => s.capabilities.inAppUpdater);
  const updatesThrough = usePlatformStore((s) => s.desktop?.updates ?? null);
  const phase = useUpdateStore((s) => s.phase);
  const restartHold = useUpdateStore((s) => s.restartHold);
  const [appVersion, setAppVersion] = useState<string | null | undefined>(undefined);
  const [commit, setCommit] = useState<string | null | undefined>(undefined);

  useEffect(() => {
    let live = true;
    void getVersion()
      .then((version) => {
        if (live) setAppVersion(version);
      })
      .catch((raw: unknown) => {
        logFailure("settingsStone.version")(raw);
        if (live) setAppVersion(null);
      });
    void buildCommit()
      .then((sha) => {
        if (live) setCommit(sha);
      })
      .catch((raw: unknown) => {
        logFailure("settingsStone.buildCommit")(raw);
        if (live) setCommit(null);
      });
    return () => {
      live = false;
    };
  }, []);

  const statusText = updateStatusSentence(phase);

  return (
    <div
      data-settings-stone-summary="about"
      className="flex min-w-0 flex-col gap-2 text-foreground text-sm"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="text-muted-foreground">Installed version</span>
        <span className="font-mono text-xs">
          {appVersion === undefined ? "…" : (appVersion ?? "unknown")}
        </span>
      </div>
      <div className="flex items-center justify-between gap-2">
        <span className="text-muted-foreground">Built from</span>
        <span className="font-mono text-xs">
          {commit === undefined ? "…" : (commit ?? "unknown")}
        </span>
      </div>
      {statusText !== null ? (
        <p
          role={phase.kind === "error" ? "alert" : "status"}
          className={phase.kind === "error" ? "text-held text-xs" : "text-muted-foreground text-xs"}
        >
          {statusText}
        </p>
      ) : !inAppUpdater && updatesThrough !== null ? (
        <p className="text-muted-foreground text-xs">{updatesThrough}</p>
      ) : (
        <p className="text-muted-foreground text-xs">
          Open About to check for updates, inspect network destinations, or manage logs.
        </p>
      )}
      {phase.kind === "installedNeedsRestart" && (
        <p className="text-muted-foreground text-xs">{selfRestartNote(restartHold)}</p>
      )}
    </div>
  );
}

export function SettingsStoneBody({ bodyKey }: PlaceBodyProps) {
  const capabilityState = useCapabilitiesStore((s) => s);
  const registry = useShellRegistry((s) => s.registry);
  const [deviceRevision, setDeviceRevision] = useState(0);
  const scope = useMemo<SettingsScope>(
    () => ({
      open: true,
      onOpenChange: goToRootView,
      deviceRevision,
      deviceRenamed: () => setDeviceRevision((revision) => revision + 1),
    }),
    [deviceRevision],
  );

  const category = useMemo(
    () =>
      settingsCategories(registry, capabilityState).find((candidate) => candidate.id === bodyKey),
    [registry, capabilityState, bodyKey],
  );

  const stoneIds = useMemo(
    () => (category === undefined ? [] : stoneSectionsOf(category)),
    [category],
  );

  const slots = useMemo(
    () =>
      category === undefined
        ? []
        : stoneIds.flatMap((id) => {
            const section = category.sections.find((entry) => entry.id === id);
            if (section === undefined) return [];
            return [
              {
                id,
                slot: settingsSectionSlot(section.component, scope, capabilityState.capabilities),
              },
            ];
          }),
    [category, stoneIds, scope, capabilityState.capabilities],
  );

  const containerRef = useRef<HTMLDivElement | null>(null);
  const [rendered, setRendered] = useState<ReadonlySet<string> | null>(null);

  useLayoutEffect(() => {
    const root = containerRef.current;
    if (root === null) return;
    const measure = () => {
      const next = new Set<string>();
      for (const id of stoneIds) {
        if (root.querySelector(`[data-settings-section="${id}"]:not(:empty)`)) {
          next.add(id);
        }
      }
      setRendered((prev) =>
        prev && prev.size === next.size && [...next].every((id) => prev.has(id)) ? prev : next,
      );
    };
    measure();
    const observer = new MutationObserver(measure);
    observer.observe(root, { childList: true, subtree: true });
    return () => observer.disconnect();
  }, [stoneIds]);

  const notes = slots.flatMap(({ id, slot }) =>
    rendered === null || rendered.has(id) ? (slot.staysHere ?? []) : [],
  );
  const showAboutSummary = bodyKey !== undefined && categoryHasStoneSummary(bodyKey);

  if (slots.length === 0 && !showAboutSummary) {
    return null;
  }

  return (
    <div
      ref={containerRef}
      data-settings-stone-category={bodyKey}
      className="dark room-river settings-stone-body flex min-w-0 flex-col gap-4 text-foreground text-sm"
    >
      {showAboutSummary && <UpdateStatusSummary />}
      {slots.length > 0 && (
        <div className="settings-stone-sections flex min-w-0 flex-col gap-4 empty:hidden">
          {slots.map(({ id, slot }) => (
            <div key={id} data-settings-section={id} className="min-w-0 empty:hidden">
              {slot.node}
            </div>
          ))}
        </div>
      )}
      {notes.length > 0 && (
        <footer className="flex flex-col gap-3 border-border border-t pt-3 text-muted-foreground text-xs">
          {NOTE_KINDS.map(({ kind, title }) => {
            const said = notes.filter((note) => kindOf(note) === kind);
            return said.length === 0 ? null : (
              <div key={kind} className="flex flex-col gap-1">
                <p className="font-medium text-foreground">{title}</p>
                <ul className="flex list-disc flex-col gap-1 pl-4">
                  {said.map((note) => (
                    <li key={note.text}>{note.text}</li>
                  ))}
                </ul>
              </div>
            );
          })}
        </footer>
      )}
    </div>
  );
}
