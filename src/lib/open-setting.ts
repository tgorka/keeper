/**
 * Unified router for every affordance that leads to a Settings section or a folder's proposed texts
 * (all-in-river Epic 2, Story 2.2: E02-REQ-05 & E02-REQ-06).
 *
 * Kept strictly free of static Settings UI and `src/lib/places/signals.ts` imports so callers in
 * `river-view.tsx`, `feeds.tsx`, and shell surfaces keep `journey lazy JS` flat and stay clean for
 * the web extension build (`check:web-extension`).
 *
 * Two refusal gates are respected with zero stale state on cancel:
 * 1. `holdViewDoor`: leaving a dirty room over the River asks `beforeLeave` before queuing any
 *    `settingsUiStore.reveal`, `settingsStoneStore` drill-in, or `askedTextsStore` target.
 * 2. `file.leave`: opening the Settings stone (`own: true`) or a folder stone on the River asks
 *    before leaving an unsaved file on the writing stone, running `onArrive` only once arrival
 *    commits.
 */
import { goToView, viewIsThere } from "@/lib/go-to-view";
import { nodeLink } from "@/lib/links/keeper-link";
import { landOnRiverNodeNow, landOnRiverNow } from "@/lib/places/requested-place";
import { categoryOf, type SettingsSectionId } from "@/lib/settings-categories";
import { settingsSurfaceOf } from "@/lib/settings-surface";
import { askForChanges } from "@/lib/stores/asked-changes";
import { hiddenViews } from "@/lib/stores/hidden-views";
import { askForTexts, openFolderTexts } from "@/lib/stores/proposed-texts";
import { settingsStoneStore } from "@/lib/stores/settings-stone";
import { settingsUiStore } from "@/lib/stores/settings-ui";

const SETTINGS_PLACE_ID = "settings";

/**
 * Land the person on `section` (optionally focusing `focusId`):
 * - Checks `viewIsThere("settings")` first; if Settings is hidden, toasts once and returns `false`
 *   with zero state mutation.
 * - For `"stone"` sections when the desktop River is active (`currentRiverState() === "there"` and
 *   not reduced-capability): opens the own Settings stone (`own: true`, bypassing any org
 *   `settings/` folder) and drills straight into `categoryOf(section)` with `focusSection` /
 *   `focusId` only once `holdViewDoor` and `file.leave` both approve.
 * - For `"room"` sections, or whenever the River is unavailable/hidden/failed/reduced-capability:
 *   opens the Settings view via `goToView("settings", onCommit)` and queues `revealSection` only
 *   inside `onCommit`.
 * - Optional `onCommit` runs right alongside the committed reveal/drill-in (e.g. seeding a
 *   pending connection draft only once the view switch approves).
 */
export function openSetting(
  section: SettingsSectionId,
  focusId?: string,
  onCommit?: () => void,
): boolean {
  if (!viewIsThere("settings")) {
    return false;
  }
  if (settingsSurfaceOf(section) === "stone") {
    const category = categoryOf(section);
    const landed = landOnRiverNow(SETTINGS_PLACE_ID, {
      own: true,
      onArrive: () => {
        onCommit?.();
        settingsStoneStore.getState().openSection(category, section, focusId ?? null);
      },
    });
    if (landed) {
      return true;
    }
  }
  return goToView("settings", () => {
    onCommit?.();
    settingsUiStore.getState().revealSection(section, focusId);
  });
}

/** Where the changes a program proposed are decided, at the first of `ids` that is open by then. */
export const openChanges = (ids: readonly string[]): boolean =>
  viewIsThere("settings") && goToView("settings", () => askForChanges(ids));

export interface ProposedTextsLead {
  readonly folder: string;
  readonly domain?: string;
  readonly server?: string;
  readonly link?: string;
  readonly title?: string;
}

/**
 * Open the proposed texts waiting for a folder (E02-REQ-06, D-85):
 * - When the desktop River is active and a node link (or `domain` + `folder`) is known, navigates
 *   directly to that folder's stone on the River and opens its inline proposed-texts review panel
 *   only once arrival commits — without opening Settings.
 * - Otherwise (River absent/hidden/failed/reduced-capability, or no domain/link known), falls back
 *   to Settings › Local socket focused on `textsHeadingId(folder)` inside `goToView`'s `onCommit`.
 */
export function openProposedTexts({
  folder,
  domain,
  server,
  link,
  title,
}: ProposedTextsLead): boolean {
  const inSettings = () =>
    viewIsThere("settings") && goToView("settings", () => askForTexts(folder));
  const resolvedLink = link ?? (domain === undefined ? null : nodeLink(domain, folder));
  if (resolvedLink !== null) {
    const landed = landOnRiverNodeNow(resolvedLink, {
      onArrive: (located) => {
        // A link names no server: of two with a drive of one name it finds the first one's, which
        // seldom knows the node (`onMissing`) and must not be decided for if it does.
        if (server !== undefined && located.server !== server) {
          inSettings();
          return;
        }
        openFolderTexts({
          server: server ?? located.server,
          domain: domain ?? located.domain,
          folder,
          title: title ?? located.title,
        });
      },
      // With no Settings either, the map says itself that it is not there.
      onMissing: hiddenViews().includes("settings") ? undefined : inSettings,
    });
    if (landed) {
      return true;
    }
  }
  return inSettings();
}
