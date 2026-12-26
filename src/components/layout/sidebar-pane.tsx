import { type LucideIcon, Minimize2, WifiOff } from "lucide-react";
import type { ReactNode } from "react";
import { AccountStatusLine } from "@/components/account/account-status-line";
import { AccountFooter } from "@/components/layout/account-footer";
import { CompanionEntry } from "@/components/layout/companion-entry";
import {
  FOLD_STRIP,
  FOLD_STRIP_SLOT,
  FOLD_STRIP_TITLE_SLOT,
  FoldStripHead,
  FoldStripName,
} from "@/components/layout/fold-strip";
import { NetworksGroup } from "@/components/layout/networks-group";
import { PinnedCompanionButton } from "@/components/layout/pinned-companion-button";
import { SpacesGroup } from "@/components/layout/spaces-group";
import { Button } from "@/components/ui/button";
import { Lamp } from "@/components/ui/lamp";
import { ScrollArea } from "@/components/ui/scroll-area";
import { IconHint } from "@/components/ui/tooltip";
import { exitFullscreen } from "@/hooks/use-fullscreen";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { BRIDGE_HEALTH_LABEL, BRIDGE_HEALTH_LAMP } from "@/lib/bridges";
import { iconFor } from "@/lib/contributions/icons";
import type { CapabilitiesVm, ShellRegistryVm } from "@/lib/ipc/client";
import { phoneRoutesView } from "@/lib/phone-surfaces";
import { useRoomOnStone } from "@/lib/room/ground";
import { useShellOffline } from "@/lib/stores/account-status";
import { useWorstBridgeHealth } from "@/lib/stores/bridge-health";
import {
  type CapabilitiesState,
  capabilitiesStore,
  useCapabilitiesStore,
} from "@/lib/stores/capabilities";
import { COMPANION_VIEW } from "@/lib/stores/companion-inside";
import { usePendingDraftCount } from "@/lib/stores/drafts";
import { useFullscreen } from "@/lib/stores/fullscreen";
import { hiddenViews, useHiddenViews } from "@/lib/stores/home";
import {
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
  usePrimaryView,
} from "@/lib/stores/primary-view";
import { useDraftedCount } from "@/lib/stores/proposed-drafts";
import { presentViews, shellRegistryStore, useShellRegistry } from "@/lib/stores/shell-registry";
import { cn } from "@/lib/utils";

export interface SidebarView {
  label: string;
  icon: LucideIcon;
  /** The primary view this entry switches to.
   *
   * Carried on the entry rather than derived from `label` at the call site: the
   * label-to-view mapping used to be a ten-deep nested ternary duplicated once
   * for the click handler and once for `aria-current`, which meant every new
   * surface had to be spelled in three places and a miss produced a nav row
   * that highlighted the wrong entry. One field, one lookup, no ladder. */
  view: PrimaryView;
}

interface SidebarPaneProps {
  collapsed: boolean;
  /**
   * Fold or unfold the whole menu, or `null` where the viewport has already
   * decided.
   *
   * A nullable callback rather than a `foldable` boolean beside a handler: two
   * fields that must agree is a state where "foldable and no handler" compiles,
   * and the symptom is a button that does nothing.
   */
  onToggleFold: (() => void) | null;
  /** In the phone's drawer: as wide as that is. */
  fills?: boolean;
}

/** Exact offline-pill copy (UX-DR18) — kept verbatim. Exported so the phone
 * pull-to-refresh (Story 13.6) resolves its spinner into the same pill copy. */
export const OFFLINE_PILL_TEXT =
  "Offline — showing your local archive. Messages queue until you're back.";

/**
 * What the drawer calls itself (Story 48.3).
 *
 * The other three foldable surfaces had a name in {@link SURFACE_COLUMNS} and
 * this one had none at all — its only self-description was the verb on its own
 * fold control, "Expand menu". So the word the control already says is the word
 * the drawer now shows, which is also what keeps the two from disagreeing: the
 * visible label is contained in the control's accessible name (WCAG 2.5.3).
 */
export const SIDEBAR_TITLE = "Menu";

/** The drawer's width, per state. Exported so the drag band's drawer column
 * (`app-shell.tsx`) is painted at exactly the drawer's width: the band and the
 * drawer sit edge to edge, and a desync between them is the visible seam
 * AD-34-3 exists to prevent.
 *
 * Collapsed is {@link FOLD_STRIP.widthClass} and not a literal of its own: this
 * used to be `w-12` here and `48` in `surface-column.tsx`, each with a comment
 * pointing at the other. */
/**
 * The drawer's two widths.
 *
 * `expanded` was 260px, which was roughly twice what the drawer holds. It went
 * to 130px on a measurement of the navigation rows — the widest is
 * "Recordings", which wants 117px — and 130px was wrong, because the navigation
 * rows are not the tightest thing in here.
 *
 * The tightest is "Add account" in the footer, which sits inside a button with
 * its own horizontal padding rather than in the navigation's inset. Measured
 * against the built stylesheet, space left after the label before the button's
 * own padding:
 *
 *   130px   Add account  0px    Recordings   6px
 *   152px   Add account  4px    Recordings  28px
 *   156px   Add account  8px    Recordings  32px
 *
 * At 130px the footer label ended exactly on its padding — nothing clipped, and
 * nothing between the word and the edge either, which is what reads as a row
 * pushed against one side. 156px gives it 8px, which is the inset the drawer
 * uses everywhere else, so the label sits in the same rhythm as everything
 * above it.
 *
 * The account handle in the footer still truncates, which is a truncation and
 * not a clip: it had an ellipsis at 260px too, and the synced glyph that used
 * to sit beside it is gone (`SyncGlyph`).
 */
export const SIDEBAR_WIDTH_CLASS = {
  collapsed: FOLD_STRIP.widthClass,
  expanded: "w-[156px]",
} as const;

/** The id the fold control's `aria-controls` points at.
 *
 * The list of views, not the whole drawer: the footer and the offline pill stay
 * put and stay reachable while the drawer is folded, so pointing this at the
 * `<nav>` would claim the fold hides them. Naming the region the control
 * genuinely opens and closes is the requirement; a `aria-controls` on the nav
 * would be correct and would also make the relationship untestable by name. */
const VIEWS_LIST_ID = "sidebar-views";

/**
 * Where a folded-rail indicator sits on the button it marks.
 *
 * One constant for the Bridges health lamp and the Approvals count dot,
 * because they had drifted to `top-1.5 right-1.5` and `top-1 right-1` — two
 * corners for one idea, on two rows a person sees at once.
 *
 * The offset is arithmetic rather than taste. A folded button is `size-9` with
 * a 1px border, so its padding box is 34px and the 16px glyph centred in it
 * occupies [10,26] on both axes. Both indicators are 6px — the lamp's own
 * size, which the count dot was ignoring at `size-2`. At 1px from the corner
 * one occupies [28,34] x [2,8]: clear of the glyph by 2px in x AND in y, where
 * the shipped offsets overlapped its top-right corner by 3px in both. It also
 * sits wholly inside the button's 7px `rounded-md` corner — 5.83px from that
 * arc's centre against a 7px radius — so it nests in the corner rather than
 * hanging off it.
 */
const RAIL_INDICATOR = "absolute top-px right-px";

/**
 * The nav registry for one build: the present views of the shell registry, in
 * host order without those this device's home hides, each only where its
 * condition holds for `capabilities` — never a
 * dead button on a platform that cannot record (AD-27), a machine with no
 * usable `git` (AD-41), or a build with no folder sync to hold a vault
 * (FR-122). Pure over the registry the shell mounted with, so the phone's
 * routing test can enumerate exactly what the drawer would draw for any
 * capability shape.
 */
export function sidebarViews(capabilities: CapabilitiesVm): SidebarView[] {
  return viewsOf(
    shellRegistryStore.getState().registry,
    { ...capabilitiesStore.getState(), capabilities },
    hiddenViews(),
  );
}

function viewsOf(
  registry: ShellRegistryVm | null,
  capabilities: CapabilitiesState,
  hidden: readonly string[],
): SidebarView[] {
  return presentViews(registry, capabilities, hidden).map((view) => ({
    label: view.title,
    icon: iconFor(view.icon),
    // The registry's view ids are mostly the `app` module's `PrimaryView` enum,
    // from which the frontend's union is generated (124.1); another module may
    // contribute a view of its own (the graph module's `journey`, E02-REQ-48),
    // whose id the shell routes the same way through `VIEWS`.
    view: view.id as PrimaryView,
  }));
}

/** `rows` of `views` with the companion's entry after Atlas, or before Settings where there is none. */
function beside(views: readonly SidebarView[], rows: ReactNode[], entry: ReactNode): ReactNode[] {
  const atlas = views.findIndex(({ view }) => view === RIVER_VIEW);
  const settings = views.findIndex(({ view }) => view === "settings");
  const at = atlas >= 0 ? atlas + 1 : settings >= 0 ? settings : rows.length;
  return [...rows.slice(0, at), entry, ...rows.slice(at)];
}

export function SidebarPane({ collapsed, onToggleFold, fills = false }: SidebarPaneProps) {
  const offline = useShellOffline();
  // Controlled state for the Settings dialog (Story 2.6). Only the Settings view
  // button opens it.
  // The active primary view (Story 4.2 / 6.1): "Chats" switches to the Unified
  // Inbox, "Archive" to the Archive window, "Bridges" to the Bridges surface.
  // Reflected as `aria-current` + accent styling.
  const primaryView = usePrimaryView();
  const roomOnStone = useRoomOnStone();
  // The sidebar Bridges health roll-up (Story 6.5): the single worst state across
  // every monitored bridge session, rolled up from the Rust-authoritative
  // bridge-health store. `null` when nothing is monitored (no dot).
  const bridgeHealth = useWorstBridgeHealth();
  // The count of chats with a pending draft across all accounts (Story 7.3), and of what
  // programs on this computer drafted (D-53). Drives the amber "Approvals" count badge —
  // shown only when at least one draft is held.
  const pendingDraftCount = usePendingDraftCount() + useDraftedCount();
  const capabilityState = useCapabilitiesStore((s) => s);
  const capabilities = capabilityState.capabilities;
  const shellRegistry = useShellRegistry((s) => s.registry);
  // On the phone this pane is the drawer (Story 13.3), and a row there must
  // land on a level of the stack (Story 66.1, AD-197): the registry is
  // filtered to the views `phone-surfaces.ts` routes, so a surface the phone
  // has not been given yet is absent rather than a tap that does nothing
  // (AD-27). Off the phone the registry is drawn whole.
  const { phone } = useShellLayout();
  const fullscreen = useFullscreen();
  const hidden = useHiddenViews();
  const registry = viewsOf(shellRegistry, capabilityState, hidden);
  // Spaces and Networks only filter the Inbox, so they go with it.
  const inboxShown = !hidden.includes("inbox");
  const views = phone
    ? registry.filter((entry) => phoneRoutesView(entry.view, capabilities))
    : registry;

  // The way back, built once and placed twice: bare while the drawer is open
  // and its title says which drawer this is, tooltipped while it is folded and
  // the tooltip is the only thing that can.
  //
  // Lowercase, because the name is a sentence and {@link SIDEBAR_TITLE} is the
  // word in it. WCAG 2.5.3 asks that the visible label be IN the accessible
  // name, ignoring case, and "Collapse Menu" mid-sentence is a typo.
  const foldName = `${collapsed ? "Expand" : "Collapse"} ${SIDEBAR_TITLE.toLowerCase()}`;
  const FoldGlyph = collapsed ? FOLD_STRIP.unfoldIcon : FOLD_STRIP.foldIcon;
  const foldControl = (
    <IconHint label={foldName} side="right">
      <Button
        type="button"
        variant="ghost"
        // A head control: the drawer's head is the same 40px pane-header band as
        // every other foldable surface's, and this is the size a control in one
        // is. See `fold-strip.tsx` — the drawer used to spend 36px here and stand
        // 4px taller than the panel header beside it.
        size={FOLD_STRIP.headControlSize}
        aria-label={foldName}
        aria-expanded={!collapsed}
        aria-controls={VIEWS_LIST_ID}
        data-slot="sidebar-fold"
        className="shrink-0"
        onClick={onToggleFold ?? undefined}
      >
        <FoldGlyph aria-hidden="true" />
      </Button>
    </IconHint>
  );

  return (
    <nav
      // Not the drawer's display name: this landmark is the LIST of views, and
      // the footer and the offline pill below it are outside what the fold
      // hides. {@link SIDEBAR_TITLE} is what the surface calls itself.
      aria-label="Views"
      data-river-menu={primaryView === RIVER_VIEW || roomOnStone ? "" : undefined}
      data-companion-menu={primaryView === COMPANION_VIEW ? "" : undefined}
      data-fold-strip={collapsed ? FOLD_STRIP_SLOT : undefined}
      className={cn(
        "flex h-full min-h-0 shrink-0 flex-col border-border border-r bg-sidebar last:border-r-0",
        fills ? "w-full" : collapsed ? SIDEBAR_WIDTH_CLASS.collapsed : SIDEBAR_WIDTH_CLASS.expanded,
      )}
    >
      {/* The drawer's name, and the control that folds it (Story 45.20,
          UX-DR81; Story 48.3).

          A real `<button>` in the tab order with an accessible name that says
          which way it goes, plus `aria-expanded` on the region it controls, so
          the folded rail is navigable by keyboard and announced rather than
          being a strip of glyphs. Absent — not disabled — where the viewport
          has already folded the drawer, because there is nothing it could
          honestly do at that width.

          Folded, the way back keeps the tooltip — it is the only thing that
          says what pressing it DOES — and the drawer's own name moves to the
          spine at the foot of the strip (`FoldStripName`), where it costs the
          controls nothing. */}
      {(!collapsed || onToggleFold !== null) && (
        <FoldStripHead className={collapsed ? "justify-center" : undefined}>
          {!collapsed && (
            <h2 data-slot={FOLD_STRIP_TITLE_SLOT} className={FOLD_STRIP.titleClass}>
              {SIDEBAR_TITLE}
            </h2>
          )}
          {onToggleFold !== null && foldControl}
        </FoldStripHead>
      )}
      {/* `shrink` and not `flex-1` while folded: the views take the height they
          need and the spine below takes whatever is left, so a drawer with more
          Spaces than fit loses its name rather than its scroll. Open, there is
          no spine and the scroller is the flexible child again. */}
      <ScrollArea className={cn("min-h-0", collapsed ? "shrink" : "flex-1")}>
        {/* The primary views and both data-driven groups scroll as one, so the
            footer below stays reachable however many Spaces or Networks the user
            belongs to (AD-34-4).

            Folded, this wrapper owns the strip's inset and its rhythm for
            EVERYTHING under the head — the views and both groups — because the
            groups are siblings of the list, not children of it. That is what
            was broken: the list was `p-2`/`gap-1` and the groups were
            `px-1`/`gap-0.5`, so the strip changed inset and spacing halfway
            down at the SPACES boundary. One padded, gapped container cannot. */}
        <div
          data-fold-strip-items={collapsed ? "inset" : undefined}
          className={cn(
            "flex flex-col",
            collapsed && FOLD_STRIP.bodyPadClass,
            collapsed && FOLD_STRIP.gapClass,
          )}
        >
          <ul
            id={VIEWS_LIST_ID}
            data-fold-strip-items={collapsed ? "nested" : undefined}
            className={cn(
              "flex flex-col",
              FOLD_STRIP.gapClass,
              collapsed ? "items-center" : FOLD_STRIP.padClass,
            )}
          >
            {beside(
              views,
              views.map((view) => {
                const Icon = view.icon;
                // Every entry switches the primary view — Settings included, since
                // it stopped being a dialog — and reflects it as `aria-current`.
                const target = view.view;
                const onClick = () => primaryViewStore.getState().setView(target);
                const active = primaryView === target;
                // The Bridges entry carries the worst-state health roll-up lamp
                // (Story 6.1): shown only when at least one bridge reports
                // non-null health. The dot it replaces was `aria-hidden` AND
                // hue-only, so the rolled-up health of every bridge reached a
                // screen reader not at all and a dichromat as one of three
                // near-identical tints. Shape carries it on screen; the word is
                // spliced into the row's own name below.
                const showHealthLamp = view.view === "bridges" && bridgeHealth !== null;
                const healthWord = bridgeHealth === null ? null : BRIDGE_HEALTH_LABEL[bridgeHealth];
                const healthDot =
                  showHealthLamp && bridgeHealth !== null ? (
                    <Lamp
                      state={BRIDGE_HEALTH_LAMP[bridgeHealth]}
                      label={null}
                      data-slot="bridge-health-rollup"
                      className="ml-auto"
                    />
                  ) : null;
                // The "Approvals" entry carries an amber count badge (Story 7.3): the
                // number of drafts that wait there, shown only when > 0 ("written,
                // not sent"). Amber (`--held`) marks the badge — nothing else.
                const showApprovalBadge = view.view === "approval" && pendingDraftCount > 0;
                const approvalBadge = showApprovalBadge ? (
                  <span
                    data-slot="approval-count"
                    aria-hidden="true"
                    className="ml-auto inline-flex min-w-5 shrink-0 items-center justify-center rounded-full bg-held px-1.5 py-0.5 font-medium text-meta text-held-foreground leading-none"
                  >
                    {pendingDraftCount}
                  </span>
                ) : null;
                // One name, both rail widths. Folded, the button's `aria-label`
                // replaces its contents outright; unfolded, a name built from
                // contents would concatenate "Bridges" and the lamp's word with
                // no separator between them — the accessible-name algorithm
                // trims each text node before joining, so no amount of padding
                // inside the lamp fixes it and the row would announce
                // "BridgesDisconnected". Naming the row here settles both.
                const rowName = [
                  view.label,
                  showApprovalBadge ? `${pendingDraftCount} pending` : null,
                  showHealthLamp ? healthWord : null,
                ]
                  .filter((part) => part !== null)
                  .join(", ");
                if (collapsed) {
                  return (
                    <li key={view.label}>
                      <IconHint label={rowName} side="right">
                        <Button
                          type="button"
                          variant="ghost"
                          size={FOLD_STRIP.controlSize}
                          aria-label={rowName}
                          aria-current={active ? "page" : undefined}
                          className={cn("relative", active && "bg-accent text-accent-foreground")}
                          onClick={onClick}
                        >
                          <Icon aria-hidden="true" />
                          {showHealthLamp && bridgeHealth !== null && (
                            <Lamp
                              state={BRIDGE_HEALTH_LAMP[bridgeHealth]}
                              label={null}
                              data-slot="bridge-health-rollup"
                              className={RAIL_INDICATOR}
                            />
                          )}
                          {showApprovalBadge && (
                            <span
                              aria-hidden="true"
                              data-slot="approval-count"
                              className={cn(RAIL_INDICATOR, "size-1.5 rounded-full bg-held")}
                            />
                          )}
                        </Button>
                      </IconHint>
                    </li>
                  );
                }
                return (
                  <li key={view.label}>
                    <Button
                      type="button"
                      variant="ghost"
                      aria-label={rowName}
                      aria-current={active ? "page" : undefined}
                      className={cn(
                        "w-full justify-start gap-2",
                        active && "bg-accent text-accent-foreground",
                      )}
                      onClick={onClick}
                    >
                      <Icon aria-hidden="true" />
                      {view.label}
                      {healthDot}
                      {approvalBadge}
                    </Button>
                  </li>
                );
              }),
              <CompanionEntry key={COMPANION_VIEW} collapsed={collapsed} />,
            )}
          </ul>
          {/* SPACES group (Story 4.5): a single-select list of the Matrix Spaces
              the user belongs to, filtering the Unified Inbox. Rendered after
              the primary views, before the footer. Hidden entirely when there
              are no Spaces.

              **It renders folded now** (Story 45.20). It used to be suppressed
              on the rail "because it needs labels + names", which is exactly
              the outcome UX-DR81 refuses: folding the menu silently removed a
              whole navigation surface rather than shrinking it, so a person who
              folded the drawer lost their Spaces until they unfolded it again.
              An avatar with an accessible name is a name; a missing row is not. */}
          {inboxShown && <SpacesGroup collapsed={collapsed} />}
          {/* NETWORKS group (Story 4.6): a single-select list of the distinct
              bridged Networks connected across all accounts, filtering the
              Unified Inbox. Rendered immediately after SPACES. Hidden entirely
              when there are no bridged rooms, and folded rather than dropped on
              the rail, for the reason above. */}
          {inboxShown && <NetworksGroup collapsed={collapsed} />}
        </div>
      </ScrollArea>
      {/* The drawer's name, down the spine, in the space between the last view
          and the footer — the same treatment every other folded strip in the
          shell wears (`fold-strip.tsx`). */}
      {collapsed && <FoldStripName name={SIDEBAR_TITLE} />}
      {/* Persistent sidebar-footer region (pushed to the bottom with `mt-auto`):
          the offline pill directly ABOVE the account row, both inside the footer
          region. The account row is always mounted while signed in; the pill
          shows only while disconnected. */}
      <div className="mt-auto flex shrink-0 flex-col">
        {!phone && <PinnedCompanionButton collapsed={collapsed} />}
        {!phone &&
          fullscreen &&
          (collapsed ? (
            <div className="flex shrink-0 justify-center border-border border-t p-1.5">
              <IconHint label="Exit full screen (F11)" side="right">
                <Button
                  type="button"
                  variant="ghost"
                  size={FOLD_STRIP.controlSize}
                  aria-label="Exit full screen"
                  data-slot="exit-fullscreen"
                  onClick={() => void exitFullscreen()}
                >
                  <Minimize2 aria-hidden="true" />
                </Button>
              </IconHint>
            </div>
          ) : (
            <div className="border-border border-t px-2 py-1.5">
              <Button
                type="button"
                variant="ghost"
                size="sm"
                data-slot="exit-fullscreen"
                className="w-full justify-start gap-2 text-muted-foreground hover:text-foreground"
                onClick={() => void exitFullscreen()}
              >
                <Minimize2 aria-hidden="true" className="size-4" />
                Exit full screen
              </Button>
            </div>
          ))}
        {/* The account's one line (Epic 82, UX-DR116): beside the offline
            pill, in its shape, and silent unless the account is offline, needs
            a sign-in, or was blocked. */}
        <AccountStatusLine collapsed={collapsed} />
        {/* Persistent offline pill (UX-DR18): shown only while disconnected, using
            the amber `held` tokens. Non-interactive and keyboard-irrelevant;
            `role="status"` announces the connectivity change without a toast. No
            toasts for connectivity, ever. */}
        {offline &&
          (collapsed ? (
            <div
              role="status"
              aria-label={OFFLINE_PILL_TEXT}
              className="flex shrink-0 items-center justify-center border-border border-t bg-held/10 p-3 text-held"
            >
              <WifiOff aria-hidden="true" className="size-5" />
              {/* Real text content in addition to aria-label so the `role="status"`
                  live region is reliably announced by screen readers that read a
                  live region's *content* (not its label) when the rail is
                  collapsed; visually hidden behind the icon. */}
              <span className="sr-only">{OFFLINE_PILL_TEXT}</span>
            </div>
          ) : (
            <div
              role="status"
              className="flex shrink-0 items-start gap-2 border-border border-t bg-held/10 p-3 text-held text-xs"
            >
              <WifiOff aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
              <span>{OFFLINE_PILL_TEXT}</span>
            </div>
          ))}
        <AccountFooter collapsed={collapsed} />
      </div>
    </nav>
  );
}
