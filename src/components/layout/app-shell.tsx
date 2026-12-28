import {
  lazy,
  type MouseEvent,
  Suspense,
  useCallback,
  useEffect,
  useLayoutEffect,
  useState,
} from "react";
import { useStore } from "zustand";
import { AccountDialogs } from "@/components/account/account-dialogs";
import { AgentShowBanner } from "@/components/layout/agent-show-banner";
import { ChatsRoom } from "@/components/layout/chats-room";
import { MenuMeanwhile } from "@/components/layout/menu-meanwhile";
import { PanelStrip } from "@/components/layout/panel-strip";
import { PhoneShell } from "@/components/layout/phone-shell";
import { HiddenRecordingBanner } from "@/components/layout/recording-pane";
import { SIDEBAR_WIDTH_CLASS, SidebarPane } from "@/components/layout/sidebar-pane";
import { VerifyBanner } from "@/components/layout/verify-banner";
import { readCookies } from "@/components/ui/cookie-writer";
import { SystemHints, TooltipProvider } from "@/components/ui/tooltip";
import { useAccountStatuses } from "@/hooks/use-account-statuses";
import { useAgentNeed } from "@/hooks/use-agent-need";
import { useApprovalShortcut } from "@/hooks/use-approval-shortcut";
import { useBridgeHealthSubscription } from "@/hooks/use-bridge-health";
import { useBridgesShortcut } from "@/hooks/use-bridges-shortcut";
import { useCheatSheetShortcut } from "@/hooks/use-cheat-sheet-shortcut";
import { useCommandPaletteShortcut } from "@/hooks/use-command-palette-shortcut";
import { useCompanionInsideHere } from "@/hooks/use-companion-inside";
import { useEncryptionStatuses } from "@/hooks/use-encryption-statuses";
import { useFullscreenControl } from "@/hooks/use-fullscreen";
import { useGlobalHotkey } from "@/hooks/use-global-hotkey";
import { useInboxSubscription } from "@/hooks/use-inbox-subscription";
import { useKeyBackupStatuses } from "@/hooks/use-key-backup-statuses";
import { startStore } from "@/hooks/use-launch-into-agents";
import { useMenuActions } from "@/hooks/use-menu-actions";
import { useNewChatShortcut } from "@/hooks/use-new-chat-shortcut";
import { useNotesShortcut } from "@/hooks/use-notes-shortcut";
import { usePinnedCompanionSync } from "@/hooks/use-pinned-companion";
import { useQuickSwitcher } from "@/hooks/use-quick-switcher";
import { useRecordingHotkey } from "@/hooks/use-recording-hotkey";
import { useRecordingShortcut } from "@/hooks/use-recording-shortcut";
import { useSearchShortcuts } from "@/hooks/use-search-shortcuts";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { useSideMenuShortcut, useSideMenuShows } from "@/hooks/use-side-menu";
import { useEditorsKey } from "@/hooks/use-turn";
import { useUnreadJump } from "@/hooks/use-unread-jump";
import { useVerification } from "@/hooks/use-verification";
import { useViewShortcuts } from "@/hooks/use-view-shortcuts";
import { LazyCompanionView } from "@/lib/contributions/companion-view";
import { Ground } from "@/lib/contributions/ground";
import { JourneyLoading } from "@/lib/contributions/journey-view";
import { UnboundView, VIEW_PANEL_EMPTY_SENTENCES, VIEWS } from "@/lib/contributions/views";
import { riverFailureStore, useRiverState } from "@/lib/room/river-state";
import { isRoomView } from "@/lib/room/rooms";
import { menuMeanwhile } from "@/lib/side-menu";
import { isReducedCapabilityPlatform, useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useCheatSheetStore } from "@/lib/stores/cheat-sheet";
import { hydrateColumnFold } from "@/lib/stores/column-fold";
import { useCommandPaletteStore } from "@/lib/stores/command-palette";
import { COMPANION_VIEW, useOpensHere } from "@/lib/stores/companion-inside";
import { useExportStore } from "@/lib/stores/export";
import { hydrateFilesTree } from "@/lib/stores/files-tree";
import { useHiddenViews } from "@/lib/stores/home";
import { useKeyBackupModalOpen } from "@/lib/stores/key-backup";
import { useNewChatStore } from "@/lib/stores/new-chat";
import { hydratePanels, usePanelsStore } from "@/lib/stores/panels";
import { RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import { useHasApprovals } from "@/lib/stores/proposed-drafts";
import { useSearchStore } from "@/lib/stores/search";
import { presentViews, useShellRegistry } from "@/lib/stores/shell-registry";
import { useSideMenu } from "@/lib/stores/side-menu";
import { hydrateSidebarFold, sidebarFoldStore, useSidebarFold } from "@/lib/stores/sidebar-fold";
import { useOpenTranscriptPath } from "@/lib/stores/transcription";
import { useVerificationModalOpen } from "@/lib/stores/verification";
import { beginTitleBarDrag } from "@/lib/titlebar-drag";
import { cn } from "@/lib/utils";

const LazyDeviceVerificationDialog = lazy(() =>
  import("@/components/settings/device-verification-dialog").then((module) => ({
    default: module.DeviceVerificationDialog,
  })),
);
const LazyKeyBackupDialog = lazy(() =>
  import("@/components/settings/key-backup-dialog").then((module) => ({
    default: module.KeyBackupDialog,
  })),
);
const LazySearchOverlay = lazy(() =>
  import("@/components/search/search-overlay").then((module) => ({
    default: module.SearchOverlay,
  })),
);
const LazyExportDialog = lazy(() =>
  import("@/components/export/export-dialog").then((module) => ({
    default: module.ExportDialog,
  })),
);
const LazyNewChatDialog = lazy(() =>
  import("@/components/chat/new-chat-dialog").then((module) => ({
    default: module.NewChatDialog,
  })),
);
const LazyTranscribeAFileHost = lazy(() =>
  import("@/components/transcription/transcribe-a-file").then((module) => ({
    default: module.TranscribeAFileHost,
  })),
);
const LazyCommandPalette = lazy(() =>
  import("@/components/command-palette/command-palette").then((module) => ({
    default: module.CommandPalette,
  })),
);
const LazyCheatSheetOverlay = lazy(() =>
  import("@/components/cheat-sheet/cheat-sheet-overlay").then((module) => ({
    default: module.CheatSheetOverlay,
  })),
);

/**
 * Latch `true` once `open` first becomes `true` so a lazily loaded dialog stays
 * mounted after closing, preserving Radix exit transitions and focus return
 * without unmount warnings (E02-REQ-09).
 */
function useEverOpened(open: boolean): boolean {
  const [everOpened, setEverOpened] = useState(open);
  if (open && !everOpened) {
    setEverOpened(true);
  }
  return everOpened || open;
}

export function AppShell() {
  // `narrow` is the VIEWPORT's answer, not the user's. Kept under its own name
  // because the two are combined a few lines down and reading one as the other
  // is how a user's fold would silently win over "there is no room".
  const { phone, sidebarCollapsed: narrow } = useShellLayout();
  // Stream every account's connectivity into the per-account status store: the
  // switcher glyphs, the shell offline pill, and the "Queued" send caption are
  // all pure projections of that single map.
  useAccountStatuses();
  // Stream every account's device-verification status into the encryption store:
  // the verify banner and the Settings badge are pure projections of that map.
  useEncryptionStatuses();
  // Subscribe every account's interactive verification flow: an incoming request
  // auto-opens the device-verification modal, and keeper-started flows stream here.
  useVerification();
  // Stream every account's key-backup status into the key-backup store: the
  // Settings backup row is a pure projection of that map.
  useKeyBackupStatuses();
  // Stream live bridge-session health across every account into the bridge-health
  // store: the card dot + state word, the sidebar roll-up, the affected chat-row dot,
  // and the in-conversation re-link banner are pure projections of that map (Story 6.5).
  useBridgeHealthSubscription();
  // Stream the merged inbox for as long as there is an account, whatever view is on screen:
  // the chat list and the river map's Messages flag read the stores it fills (JP/AD-8).
  useInboxSubscription();
  // Wire the search entry points (⌘⇧F global, ⌘F in-chat) to the search surface.
  useSearchShortcuts();
  // Wire ⌘N to the new-chat dialog (Story 6.6).
  useNewChatShortcut();
  // Wire ⌘4 to the Bridges surface (Story 6.1).
  useBridgesShortcut();
  // Wire ⌘5 to the Recording surface (Story 16.3); a no-op unless the recording
  // capability is on (desktop macOS ≥ 13.0).
  useRecordingShortcut();
  // Wire ⌘6 to the Notes view and the ⌘⌥ notes verb cluster (Story 37.1); every
  // chord self-gates on the `notes` capability, so none of them is a dead key
  // where notes cannot exist.
  useNotesShortcut();
  // Wire ⌘3 to the Approval Pane (Story 7.3).
  useApprovalShortcut();
  // What leads to Approvals from a chat may do so here, where they are (D-53).
  useHasApprovals();
  // Keep main-window full-screen state synced and bind F11 / Ctrl+Cmd+F on desktops (C1-REQ-09).
  useFullscreenControl(!phone);
  // Hydrate the device's pinned companion conversation and surface shortcut/deep-link refusals (Story 2.3).
  usePinnedCompanionSync(!phone);
  // This window is the one the companion's own client can stand in, where the shell can lay it (D-120).
  useCompanionInsideHere();
  // A press on the notice that an agent needs the person opens its conversation.
  useAgentNeed(!phone);
  // Wire ⌘K to toggle the command palette (Story 9.1).
  useCommandPaletteShortcut();
  // Wire ⌘? to toggle the shortcut cheat sheet (Story 9.3).
  useCheatSheetShortcut();
  // Route native-menu clicks through the shared palette dispatch (Story 9.3).
  useMenuActions();
  // Wire ⌘1/⌘2 to Inbox/Archive (Story 9.2), completing the ⌘1–4 view set.
  useViewShortcuts();
  // Wire ⌃Tab/⌃⇧Tab to cycle the open chat over the rendered window (Story 9.2).
  useQuickSwitcher();
  // Wire ⌥⌘↓/⌥⌘↑ to jump next/previous-unread in the rendered window (Story 9.2).
  useUnreadJump();
  // Listen for the OS-global summon hotkey (Story 9.4): a raise switches to Inbox and
  // moves keyboard focus into the chat list via the focus-request nonce store.
  useGlobalHotkey();
  // Listen for the optional OS-global Start/Stop Recording hotkey (Story 20.4):
  // a press toggles capture through the shared recording-control module. The
  // hook self-gates on the `recording` capability (inert everywhere else).
  useRecordingHotkey();
  // Restore the panel arrangement from the last run (Story 45.1, FR-173).
  //
  // Here rather than at the panel store's module load, and here rather than
  // inside the strip: the notes list can retarget a panel while the Notes
  // surface is up and the strip has never mounted, and an unhydrated store
  // would then overwrite the remembered arrangement with one panel. Mounted at
  // the shell so it runs exactly once per app, whatever surface comes up first
  // — a restore the shell does not mount is a restore no hook-level test can
  // ever see it fail to make (DW-172). `hydratePanels` is idempotent, so
  // React's double-invoked development effects restore once.
  //
  // Not on the phone tier (Epic 65, FR-443). All four cookies below are
  // desktop state — a drawer, a panel strip, a Files tree and surface columns
  // the stack never mounts — and until AD-189 the desktop frame rendered on a
  // rotated iPhone, where a press on its drawer or a column fold wrote them,
  // and the next restore read them back into a phone that had no such
  // controls. Nothing on the phone tier reads these stores, and nothing on it
  // can write them: the sidebar is unmounted, the chat list's column is
  // `enabled: !phone`, and Files, Panels and Tasks are
  // desktop-only. So the honest thing is to leave the cookies unread there —
  // including one an older build's landscape session left behind. On the
  // desktop the effect runs at mount exactly as before; on a harness window
  // that crosses 768px it runs on the first frame of the desktop frame, and
  // each restore's own once-per-document latch keeps that a single read.
  useEffect(() => {
    if (phone) {
      return;
    }
    hydratePanels(readCookies());
  }, [phone]);
  // Restore the fold from the last run (Story 45.20, FR-198), in the same place
  // and for the same reason: the drawer is unmounted on the phone tier and can
  // be unmounted for a whole session, so a restore that lived inside it would
  // silently not happen. Idempotent, like `hydratePanels`. Before the first
  // drawing: a menu that was left folded would else stand wide for a moment.
  useLayoutEffect(() => {
    if (phone) {
      return;
    }
    hydrateSidebarFold(readCookies());
  }, [phone]);
  // Restore which folders the Files tree had open (Story 46.3), for the third
  // time and the same reason: `FilesPane` is unmounted by every surface switch,
  // which is exactly the defect — the tree forgot itself whenever you looked at
  // something else. Idempotent, like the two above.
  useEffect(() => {
    if (phone) {
      return;
    }
    hydrateFilesTree(readCookies());
  }, [phone]);
  // Restore which surface COLUMNS were folded (Story 48.1), for the fourth time
  // and the same reason, doubled: the notes rail, the note list, the Files tree
  // and the chat list live on three different primary views, and every one of
  // them is unmounted whenever another is showing. Four hydration points would
  // be four chances to forget one, and the forgotten one is invisible until
  // somebody switches surfaces twice. Idempotent, like the three above.
  useEffect(() => {
    if (phone) {
      return;
    }
    hydrateColumnFold(readCookies());
  }, [phone]);
  // The user's fold, and how it composes with the viewport's.
  //
  // OR, not "the user wins": below 1080px there is no room for a 260px drawer
  // and that has been true since long before the fold existed, so the narrow
  // viewport forces the rail and the toggle is withdrawn rather than offered as
  // a control that would lie. Above it, the choice is entirely the user's — and
  // it is remembered, so widening the window later brings back the fold they
  // chose rather than the one the window imposed.
  const menuFolded = useSidebarFold((s) => s.menu);
  const sidebarCollapsed = narrow || menuFolded;
  const toggleFold = useCallback(() => sidebarFoldStore.getState().toggleMenu(), []);
  // Beside the companion the menu is its rail, whatever it is elsewhere: the room is the
  // conversation's. Opened there, it is open for that time alone.
  const [menuBeside, setMenuBeside] = useState(false);
  const toggleBeside = useCallback(() => setMenuBeside((open) => !open), []);
  // Which primary view the shell renders: the present view of the shell
  // registry whose id is the primary view, drawn by the pane `views.tsx` binds
  // to its component (MA/AD-9). A view whose condition fails is not present, so
  // a stale "recording" primary view on a build that cannot record shows the
  // chat windows, never a dead pane; Chats and Archive name no component and
  // are the chat windows themselves. A view this device's home hides is never
  // the primary view: `home.ts` moves the shell off it in the same step.
  const primaryView = usePrimaryView();
  const capabilityState = useCapabilitiesStore((s) => s);
  const shellRegistry = useShellRegistry((s) => s.registry);
  const hidden = useHiddenViews();
  const present = presentViews(shellRegistry, capabilityState, hidden);
  const activeView = present.find((entry) => entry.id === primaryView);
  const view = activeView?.component !== null ? activeView : undefined;
  // The River is the ground of the views in `ROOMS` where this device has it (D-123): they stand over it, in the same place of the
  // page, so that it is one mount through all of them. When the River is not ready yet or not here (absent, hidden by home, or failed),
  // views open directly without `<Ground>` (E01-REQ-11).
  const riverState = useRiverState();
  useEffect(() => () => riverFailureStore.getState().setFailed(false), []);
  const riverHere = riverState === "there";
  const inGround =
    activeView !== undefined &&
    (activeView.id === RIVER_VIEW || (riverHere && isRoomView(activeView.id)));
  // The River view and its file workspace have no PhoneShell surface, so narrowing a desktop
  // window below 768px keeps River mounted (allowing FileWorkspace's narrow switcher, C1-REQ-19)
  // rather than dropping the person into PhoneShell's Inbox. Reduced-capability mobile builds
  // still always use PhoneShell (AD-189).
  // The shell draws the companion's own view, and no module contributes it (D-120).
  const companionHere = useOpensHere() && primaryView === COMPANION_VIEW;
  const phoneLayout =
    phone &&
    (isReducedCapabilityPlatform(capabilityState) || (view?.id !== "journey" && !companionHere));
  const room =
    !companionHere && activeView !== undefined && isRoomView(activeView.id)
      ? { id: activeView.id, title: activeView.title }
      : null;
  // The side menu is hidden where `Places` holds all of it, unless this device's person wants it; never where nothing else leads out.
  // The companion's own view stands over the River too, and has `Places` in its bar.
  const menuShows = useSideMenuShows(inGround || (companionHere && riverHere), !phoneLayout);
  useSideMenuShortcut(!phoneLayout);
  const menuSaid = useSideMenu((s) => s.said);
  // A start on the River begins before the River is there. What stood here until then would go again at once: it is waited for, and no
  // longer than the menu waits for it (`forced`).
  const late = useSideMenu((s) => s.forced);
  const long = useSideMenu((s) => s.long);
  const startsOn = useStore(startStore, (s) => s.to);
  const opening =
    riverState === "not-yet" && !late && (startsOn !== null || primaryView === RIVER_VIEW);
  // Whether ANY panel is holding something (Story 59.13).
  //
  // It decides whether the strip is mounted at all beside a view whose
  // document area is `beside-while-holding` (Tasks). Being a claimant —
  // `grow shrink basis-[280px] min-w-[280px]` — is RIGHT beside Files and
  // Sessions, where the strip IS the document area and an empty one advertises
  // the only route to a document. It is wrong beside Tasks, which already has
  // one (Story 59.1's detail region): mounted empty there, the strip took 628
  // of a 1024px window and left the add form 0px wide, which a DOM probe never
  // measured. A target of any kind counts: a file left open in the Files
  // surface is still a document somebody asked to keep.
  const anyPanelHolds = usePanelsStore((s) => s.panels.some((panel) => panel.target !== null));
  // The ⌘? cheat sheet is the registry's reference on every desktop (Story 9.3):
  // beside the native menu bar on a Mac, in place of one on Linux, which has none.
  // The phone tier has neither, so there the overlay is unmounted. The
  // `useCheatSheetShortcut()` hook stays wired above (rules-of-hooks) and makes
  // the same test; only the overlay is gated, so an unmounted overlay cannot render.
  const cheatSheet = useCapabilitiesStore((s) => s.hydrated && !isReducedCapabilityPlatform(s));
  // Each closed-at-boot modal/overlay is lazily imported on its first open and
  // latched mounted afterwards so exit transitions and focus return complete
  // cleanly (E02-REQ-07, E02-REQ-09).
  const verificationOpen = useVerificationModalOpen();
  const keyBackupOpen = useKeyBackupModalOpen();
  const searchOpen = useSearchStore((s) => s.isOpen);
  const exportActive = useExportStore((s) => s.isOpen || s.job !== null);
  const newChatOpen = useNewChatStore((s) => s.isOpen);
  const transcriptOpen = useOpenTranscriptPath() !== null;
  const commandPaletteOpen = useCommandPaletteStore((s) => s.isOpen);
  const cheatSheetOpen = useCheatSheetStore((s) => s.isOpen);

  const verificationMounted = useEverOpened(verificationOpen);
  const keyBackupMounted = useEverOpened(keyBackupOpen);
  const searchMounted = useEverOpened(searchOpen);
  const exportMounted = useEverOpened(exportActive);
  const newChatMounted = useEverOpened(newChatOpen);
  const transcriptMounted = useEverOpened(transcriptOpen);
  const commandPaletteMounted = useEverOpened(commandPaletteOpen);
  const cheatSheetMounted = useEverOpened(cheatSheet && cheatSheetOpen);
  // Where the platform floats the window controls over the webview (desktop macOS,
  // via the macOS-only `titleBarStyle`/`hiddenTitle` keys) the app owes the window
  // its own drag region; under a real title bar the same band would be empty space
  // under chrome the OS already draws, so it is absent there (AD-34-2).
  const overlayTitleBar = useCapabilitiesStore((s) => s.capabilities.overlayTitleBar);

  // The band starts the window drag itself rather than relying only on Tauri's
  // `data-tauri-drag-region` shim, which invokes the same `start_dragging` command
  // and then drops the promise — so a refused drag moves nothing and says nothing.
  // `beginTitleBarDrag` issues the call where its outcome can be recorded (Story
  // 34.3). Both columns keep the attribute: wherever this handler does not run,
  // the shim still behaves exactly as it did before.
  const handleBandMouseDown = useCallback((event: MouseEvent<HTMLDivElement>) => {
    // Primary button; a direct hit on the band itself, which is Tauri's own rule
    // for a bare `data-tauri-drag-region` and keeps a future child of the band
    // from becoming a drag handle; and the opening click only, because on macOS
    // the shim implements double-click-to-zoom on the following `mouseup` and a
    // drag started from the second `mousedown` would swallow that gesture.
    if (event.button !== 0 || event.detail !== 1 || event.target !== event.currentTarget) {
      return;
    }
    // Take the gesture over instead of letting the shim fire as well: one
    // `start_dragging` per mouse-down keeps the recorded outcome attributable to
    // this call, and `preventDefault` is what the shim spends the event on too —
    // suppressing the text cursor. Nothing here reads or writes React state, so
    // the mouse-down cannot re-render the band out from under the drag, and the
    // callback closes over nothing that could go stale.
    event.preventDefault();
    event.stopPropagation();
    void beginTitleBarDrag();
  }, []);

  // Settings stand there too, and are where somebody signs in.
  const editors = useEditorsKey(primaryView === "settings");

  return (
    <TooltipProvider>
      {/* `h-dvh`, not `h-screen` (Epic 65, AD-189): on a phone `100vh` is the
          LARGEST viewport — the one with the browser chrome retracted — so a
          root sized by it is taller than what is on screen and its bottom is
          off it; `100dvh` is the height the viewport has right now, and it
          follows a rotation, the keyboard's `--kb-inset` aside, and the
          safe-area insets the phone shell already pads for. On the desktop the
          two are the same number.

          Measured on the phone rig (hesperia's headless Chrome, iPhone 14 Pro
          Max metrics, 2026-09-05), a conversation open — where a headless
          viewport has no dynamic chrome, so the numbers show the TIER and its
          budget, not the `vh`/`dvh` gap:

            430×932 before  phone tier   transcript 742 of 932px = 79.6%
            932×430 before  DESKTOP tier transcript  48 of 430px = 11.2%
                            (a rail, "MENU", a Conversation list column, the
                            desktop pane's header and voice block; the Talk and
                            Send controls clipped at the bottom edge)
            430×932 → 932×430 rotated, before: desktop tier, the open
                            conversation gone, transcript 24 of 430px = 5.6%
            430×932 after   phone tier   transcript 742 of 932px = 79.6%
            932×430 after   phone tier   transcript 240 of 430px = 55.8%
                            (52px back bar, 37px state line, 102px composer;
                            bottom edge at 430 = inside the viewport)
            rotated either way, after: still the phone tier, the same
            conversation level still open, 79.6% ⇄ 55.8%

          `overflow-clip`, not `overflow-hidden`: a `hidden` box still scrolls
          when code asks it to — CodeMirror's caret reveal, `scrollIntoView`,
          `focus()` all walk up and scroll it — and it is the whole app. The owner
          saw exactly that on 2026-09-30: every pane shifted ~200px up with an
          empty band below it. A `clip` box has no scroll position at all. */}
      <div
        data-river-state={riverState}
        className="flex h-dvh flex-col overflow-clip bg-background text-foreground"
      >
        {/* One drag band, painted per column (AD-34-2, AD-34-3). It is the single
            element that both makes the window movable and clears the floating
            window controls, which is why no pane reserves an inset of its own. The
            band spans two panes with two different backgrounds, so it is painted
            per column to match what sits beneath it: one full-width `bg-background`
            strip above a `bg-sidebar` drawer reads as a seam in light mode and a
            black bar in dark, and that is the whole of the reported black strip. */}
        {overlayTitleBar && (
          <div className="flex h-7 shrink-0">
            {!phone && menuShows && (
              // biome-ignore lint/a11y/noStaticElementInteractions: the band is window chrome with no accessible semantics — an empty 28px strip whose only affordance is dragging the window with a pointer, which has no keyboard or AT analogue (the OS moves windows through its own Window menu).
              <div
                data-tauri-drag-region
                onMouseDown={handleBandMouseDown}
                className={cn(
                  "h-full shrink-0 bg-sidebar",
                  sidebarCollapsed ? SIDEBAR_WIDTH_CLASS.collapsed : SIDEBAR_WIDTH_CLASS.expanded,
                )}
              />
            )}
            {/* biome-ignore lint/a11y/noStaticElementInteractions: same as the drawer
                column above — pointer-only window chrome, no accessible semantics. */}
            <div
              data-tauri-drag-region
              onMouseDown={handleBandMouseDown}
              className="h-full flex-1 bg-background"
            />
          </div>
        )}
        {/* Not on the phone: here it sat above the stack, outside the safe
            area every phone header pads for, so the status bar covered it and
            its Verify could not be tapped (kalypso, 2026-10-18). The phone
            renders it inside the Inbox level, under its header. */}
        {!phoneLayout && <VerifyBanner />}
        {!phoneLayout && <AgentShowBanner />}
        {/* A recording still running when Recording was hidden: its pane is
            gone, so its banner, with Stop, is here until it ends. */}
        {capabilityState.capabilities.recording && hidden.includes("recording") && (
          <HiddenRecordingBanner />
        )}
        {!phoneLayout && (
          <p role="status" className="sr-only">
            {menuSaid ||
              (long && (opening || activeView?.id === RIVER_VIEW) ? menuMeanwhile() : "")}
          </p>
        )}
        <div className="flex min-h-0 min-w-0 flex-1" key={editors}>
          {phoneLayout ? (
            // The single-pane stack replaces the sidebar + panes row (Story
            // 13.1) — on a reduced-capability platform at every width, and
            // elsewhere below 768px (AD-189); the global overlays/dialogs/
            // shortcut hooks below stay mounted in both arrangements.
            <PhoneShell />
          ) : (
            <>
              {/* `onToggleFold` is `null` where the viewport has already made
                  the decision: below 1080px there is no room to unfold into, so
                  the control is absent rather than present-and-inert. A
                  disabled button whose only answer is "your window is too
                  narrow" is a worse answer than no button. */}
              {menuShows && (
                <SystemHints.Provider value={companionHere}>
                  <SidebarPane
                    collapsed={companionHere ? !menuBeside : sidebarCollapsed}
                    onToggleFold={narrow ? null : companionHere ? toggleBeside : toggleFold}
                  />
                </SystemHints.Provider>
              )}
              {companionHere || inGround ? (
                // One element through all of them: the map is one mount, and the conversation is, whatever becomes of the map.
                <Ground
                  view={room}
                  pane={
                    room === null ? null : activeView?.component == null ? (
                      <ChatsRoom />
                    ) : (
                      <>
                        {viewPane(activeView.component)}
                        {(activeView.documentArea === "beside" ||
                          (activeView.documentArea === "beside-while-holding" &&
                            anyPanelHolds)) && (
                          <PanelStrip emptySentence={VIEW_PANEL_EMPTY_SENTENCES[activeView.id]} />
                        )}
                      </>
                    )
                  }
                  whole={companionHere ? <LazyCompanionView /> : null}
                  map={riverHere || !companionHere}
                />
              ) : opening ? (
                // Nothing yet while it is not known whether this device starts there.
                startsOn !== "asking" && (
                  <JourneyLoading>
                    <MenuMeanwhile />
                  </JourneyLoading>
                )
              ) : view === undefined ? (
                <ChatsRoom />
              ) : (
                // Always `[view, strip?]`, siblings in one fragment: React
                // keeps the one `PanelStrip` at the same position, so a note
                // open in a panel keeps its editor across Files ⇄ Sessions ⇄
                // Tasks (Story 45.1, AD-109). Never a per-view wrapper holding
                // the strip — that would remount it on every switch.
                <>
                  {viewPane(view.component)}
                  {(view.documentArea === "beside" ||
                    (view.documentArea === "beside-while-holding" && anyPanelHolds)) && (
                    <PanelStrip emptySentence={VIEW_PANEL_EMPTY_SENTENCES[view.id]} />
                  )}
                </>
              )}
            </>
          )}
        </div>
      </div>

      <AccountDialogs />
      {verificationMounted && (
        <Suspense fallback={null}>
          <LazyDeviceVerificationDialog />
        </Suspense>
      )}
      {keyBackupMounted && (
        <Suspense fallback={null}>
          <LazyKeyBackupDialog />
        </Suspense>
      )}
      {searchMounted && (
        <Suspense fallback={null}>
          <LazySearchOverlay />
        </Suspense>
      )}
      {exportMounted && (
        <Suspense fallback={null}>
          <LazyExportDialog />
        </Suspense>
      )}
      {newChatMounted && (
        <Suspense fallback={null}>
          <LazyNewChatDialog />
        </Suspense>
      )}
      {transcriptMounted && (
        <Suspense fallback={null}>
          <LazyTranscribeAFileHost />
        </Suspense>
      )}
      {commandPaletteMounted && (
        <Suspense fallback={null}>
          <LazyCommandPalette />
        </Suspense>
      )}
      {cheatSheet && cheatSheetMounted && (
        <Suspense fallback={null}>
          <LazyCheatSheetOverlay />
        </Suspense>
      )}
    </TooltipProvider>
  );
}

/**
 * The pane `views.tsx` binds to a view's component; an unbound one says so in
 * one sentence and is logged once. The pane's type is the bound component
 * itself, so React keeps or replaces it exactly as it did a hand-written
 * element in the same position.
 */
function viewPane(component: string | null) {
  const Pane = component === null ? undefined : VIEWS[component];
  return Pane === undefined ? <UnboundView component={component ?? ""} /> : <Pane />;
}
