/**
 * Lazy-loaded inline body for the Settings stone on the River map (all-in-river Epic 2, Story 2.1).
 *
 * Renders a category's `"stone"` sections through the exact same `SETTINGS_SECTIONS` bindings as
 * `SettingsBody` (same live controls, IPC, file-controlled badges, confirmations, and this-device
 * notes), plus a read-only version and update status summary for `Updates & about`, and Home's own
 * choices (`HomeChoices`, all-in-river E02-REQ-08) as a category of their own. Hydrates and
 * subscribes `configLayersStore` on mount so `<FileControlled>` badges and `useSettingLocked` are
 * live even before the Settings room has ever opened.
 *
 * Loaded ONLY through dynamic `import()` from `src/lib/places/settings.tsx` so zero Settings UI
 * components enter `journey lazy JS`.
 */
import "./settings-stone-body.css";
import { getVersion } from "@tauri-apps/api/app";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { HomeChoices } from "@/components/home/home-choices";
import { selfRestartNote, updateStatusSentence } from "@/components/settings/about-section";
import { type SettingsScope, settingsSectionSlot } from "@/lib/contributions/settings";
import { logFailure } from "@/lib/failure";
import { goToRootView } from "@/lib/go-to-view";
import { type AutoUpdateVm, autoUpdateGet, buildCommit } from "@/lib/ipc/client";
import { listenConfigLayersChanged } from "@/lib/ipc/config-layers-events";
import {
  DEVICE_FILE_TITLE,
  DEVICE_ONLY_TITLE,
  type DeviceNoteKind,
  kindOf,
} from "@/lib/settings-device-notes";
import { categoryHasStoneSummary, HOME_CHOICES, stoneSectionsOf } from "@/lib/settings-surface";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { refreshConfigLayers } from "@/lib/stores/config-layers";
import { useHomeStore } from "@/lib/stores/home";
import { usePlatformStore } from "@/lib/stores/platform";
import { settingsStoneStore, useSettingsStone } from "@/lib/stores/settings-stone";
import { settingsCategories, useShellRegistry } from "@/lib/stores/shell-registry";
import { useUpdateStore } from "@/lib/stores/update";
import { typesElsewhere } from "@/lib/typing";
import { cn } from "@/lib/utils";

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
  const [autoPlan, setAutoPlan] = useState<AutoUpdateVm | undefined>(undefined);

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

  useEffect(() => {
    if (!inAppUpdater) {
      setAutoPlan(undefined);
      return;
    }
    let live = true;
    void autoUpdateGet()
      .then((plan) => {
        if (live) setAutoPlan(plan);
      })
      .catch(logFailure("settingsStone.readAutoUpdate"));
    return () => {
      live = false;
    };
  }, [inAppUpdater]);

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
      {phase.kind === "installedNeedsRestart" && autoPlan?.enabled === true && (
        <p className="text-muted-foreground text-xs">{selfRestartNote(restartHold)}</p>
      )}
    </div>
  );
}

/** What a category's body stands in: keeper's dark tokens, whatever the theme (D-123). */
const BODY_CLASS =
  "dark room-river settings-stone-body flex min-w-0 flex-col gap-4 text-foreground text-sm";

/** Home's choices as Home draws them; nothing on a device in no organisation (INV-3). */
function HomeChoicesBody() {
  const home = useHomeStore((s) => s.home);
  if (home === null || home.organisation === null) return null;
  return (
    <div data-settings-stone-category={HOME_CHOICES} className={BODY_CLASS}>
      <HomeChoices home={home} onMap />
    </div>
  );
}

export function SettingsStoneBody(props: Pick<PlaceBodyProps, "bodyKey">) {
  return props.bodyKey === HOME_CHOICES ? <HomeChoicesBody /> : <CategoryBody {...props} />;
}

function CategoryBody({ bodyKey }: Pick<PlaceBodyProps, "bodyKey">) {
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

  // Hydrate and subscribe `configLayersStore` on mount (mirroring `ConfigSourceSection`) so
  // `<FileControlled>` badges and `useSettingLocked` work on the Settings stone even when the
  // Settings room has never been opened.
  useEffect(() => {
    void refreshConfigLayers();
    if (typeof listenConfigLayersChanged !== "function") {
      return;
    }
    let active = true;
    let unlisten: (() => void) | null = null;
    void listenConfigLayersChanged(() => {
      if (active) {
        void refreshConfigLayers();
      }
    })
      .then((stop) => {
        if (active) {
          unlisten = stop;
        } else {
          stop();
        }
      })
      .catch(logFailure("settingsStone.configLayers"));
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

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
  const focusSection = useSettingsStone((s) => s.focusSection);
  const focusId = useSettingsStone((s) => s.focusId);
  const focusSeq = useSettingsStone((s) => s.focusSeq);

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

  // Scroll a targeted stone section into view and focus its named control (or section heading /
  // first focusable control) once mounted and enabled. Deferred to `requestAnimationFrame` so
  // `view.focusRiver("place")` in `use-walk.ts` and `PlaceStone`'s subhead focus cannot steal
  // focus back; clears only matching `focusSeq` once landed so StrictMode double-effects and
  // delayed `LateSettingsPlace` / async section hydration survive intact (all-in-river E02-REQ-05).
  // Bounded by a 3 s timeout and given up at the person's first press or key, wherever that is, so an
  // empty section or a disabled target never keeps the observer, and nobody who has begun to write in
  // the search bar meanwhile is taken out of it.
  useEffect(() => {
    const root = containerRef.current;
    if (focusSection === null || root === null || !stoneIds.includes(focusSection)) {
      return;
    }
    let cancelled = false;
    let scrolledSection = false;
    let raf: number | null = null;
    const seq = focusSeq;

    const resolveTarget = (sectionEl: HTMLElement): HTMLElement | null => {
      if (focusId !== null) {
        const named = sectionEl.querySelector<HTMLElement>(`#${CSS.escape(focusId)}`);
        if (named === null) return null;
        if (/^H[1-6]$/.test(named.tagName) && !named.hasAttribute("tabindex")) {
          named.tabIndex = -1;
        }
        return named;
      }
      const heading = sectionEl.querySelector<HTMLElement>("h1, h2, h3, h4, h5, h6");
      if (heading !== null) {
        if (!heading.hasAttribute("tabindex")) {
          heading.tabIndex = -1;
        }
        return heading;
      }
      const control = sectionEl.querySelector<HTMLElement>(
        'button:not([disabled]):not([aria-disabled="true"]), input:not([disabled]):not([aria-disabled="true"]):not([type="hidden"]), select:not([disabled]):not([aria-disabled="true"]), textarea:not([disabled]):not([aria-disabled="true"]), a[href], [tabindex]:not([tabindex="-1"]):not([aria-disabled="true"])',
      );
      if (control !== null) {
        return control;
      }
      if (!sectionEl.hasAttribute("tabindex")) {
        sectionEl.tabIndex = -1;
      }
      return sectionEl;
    };

    const detach = () => {
      cancelled = true;
      if (raf !== null) {
        cancelAnimationFrame(raf);
        raf = null;
      }
      clearTimeout(timer);
      observer.disconnect();
      window.removeEventListener("pointerdown", abort, true);
      window.removeEventListener("keydown", onKey, true);
    };

    const abort = () => {
      if (cancelled) return;
      detach();
      settingsStoneStore.getState().clearFocus(seq);
    };

    /** A key held down since before the landing is the press that led here. */
    const onKey = (event: KeyboardEvent) => {
      if (!event.repeat) abort();
    };

    const tryLand = (): boolean => {
      if (cancelled) return false;
      if (typesElsewhere(root)) {
        abort();
        return false;
      }
      const sectionEl = root.querySelector<HTMLElement>(
        `[data-settings-section="${CSS.escape(focusSection)}"]`,
      );
      if (sectionEl === null || sectionEl.childElementCount === 0) {
        return false;
      }
      const target = resolveTarget(sectionEl);
      if (target === null) {
        return false;
      }
      if (!scrolledSection) {
        scrolledSection = true;
        sectionEl.scrollIntoView?.({ block: "nearest" });
      }
      target.focus();
      if (target.ownerDocument.activeElement !== target) {
        return false;
      }
      target.scrollIntoView?.({ block: "nearest" });
      detach();
      settingsStoneStore.getState().clearFocus(seq);
      return true;
    };

    const schedule = () => {
      if (cancelled || raf !== null) return;
      raf = requestAnimationFrame(() => {
        raf = null;
        tryLand();
      });
    };

    const observer = new MutationObserver(() => {
      schedule();
    });
    const timer = setTimeout(abort, 3_000);
    window.addEventListener("pointerdown", abort, true);
    window.addEventListener("keydown", onKey, true);
    observer.observe(root, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["disabled", "hidden", "inert", "tabindex"],
    });
    schedule();

    return () => {
      detach();
    };
  }, [focusSection, focusId, focusSeq, stoneIds]);

  const notes = slots.flatMap(({ id, slot }) =>
    rendered === null || rendered.has(id) ? (slot.staysHere ?? []) : [],
  );
  const showAboutSummary = bodyKey !== undefined && categoryHasStoneSummary(bodyKey);

  if (slots.length === 0 && !showAboutSummary) {
    return null;
  }

  const firstVisibleId =
    rendered === null
      ? (slots[0]?.id ?? null)
      : (slots.find(({ id }) => rendered.has(id))?.id ?? null);
  const sectionsEmpty = rendered !== null && rendered.size === 0;
  const empty = sectionsEmpty && !showAboutSummary && notes.length === 0;

  return (
    <div
      ref={containerRef}
      hidden={empty}
      data-settings-stone-category={bodyKey}
      className={cn(BODY_CLASS, empty && "hidden")}
    >
      {showAboutSummary && <UpdateStatusSummary />}
      {slots.length > 0 && (
        <div
          hidden={sectionsEmpty}
          className={cn(
            "settings-stone-sections flex min-w-0 flex-col gap-4 empty:hidden",
            sectionsEmpty && "hidden",
          )}
        >
          {slots.map(({ id, slot }) => (
            <div
              key={id}
              data-settings-section={id}
              data-first-visible={id === firstVisibleId ? "" : undefined}
              className="min-w-0 empty:hidden"
            >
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
