/**
 * The panel strip: the shell's document area (Story 45.1, FR-173, AD-90,
 * UX-DR65).
 *
 * One host over {@link "@/lib/stores/panels"}. It renders every panel left to
 * right, resolves each panel's target every time it shows it, and hands the
 * resolved file to the one viewer registry (Story 45.2, AD-87) rather than
 * deciding anything about formats itself.
 *
 * # Resolution is the point, not an error path
 *
 * A panel stores an identity and nothing else — no name, no size, no absolute
 * path (see `keeper_core::panels`). So showing a panel *is* resolving it, every
 * time: the drive may have been unplugged since the last render, the file may
 * have been renamed on another device, the profile may have been removed. A
 * target that no longer resolves renders the reason and **keeps its place**, so
 * the pane comes back when the drive does. Dropping it would be the same
 * mistake as an app that forgets your open tabs because the network blinked.
 *
 * Every reason a `file` target cannot resolve is composed in Rust and rendered
 * verbatim: `keeper_sync::browse` already words "this volume is not attached",
 * "something else is mounted there" and "this folder is not on disk", and it
 * words them from the same function the Files tree shows them from. Two
 * surfaces wording the absent drive differently is how a user concludes they
 * are two different problems.
 *
 * # Not every target is a document
 *
 * A `file` is the strip's own kind. Every other kind — a note, a task run — is
 * a feature's contribution, bound through `src/lib/contributions/panels.tsx`
 * (story 124.3): the strip asks the kind how it resolves, what it is called,
 * whether it draws the header row and what its body is, and decides none of
 * that itself.
 */
import { X } from "lucide-react";
import { type CSSProperties, type ReactNode, useEffect, useMemo, useState } from "react";
import {
  FOLD_STRIP,
  FOLD_STRIP_SLOT,
  FoldStripHead,
  FoldStripName,
} from "@/components/layout/fold-strip";
import { PaneHeader } from "@/components/layout/pane-header";
import { Slot } from "@/components/layout/slot";
import { Button } from "@/components/ui/button";
import { IconHint } from "@/components/ui/tooltip";
import {
  HOST_PANEL_KIND,
  PANEL_FILE_ACTIONS,
  PANEL_FILE_ACTIONS_SLOT,
  PANEL_KINDS,
} from "@/lib/contributions/panels";
import { logFailure } from "@/lib/failure";
import {
  type FilesEntryVm,
  type FilesListingVm,
  type PanelTargetVm,
  syncBrowse,
} from "@/lib/ipc/client";
import type { RegistryPanelKindVm } from "@/lib/ipc/gen/RegistryPanelKindVm";
import {
  isIpcError,
  PANEL_NO_VAULT_SENTENCE,
  PANEL_REASON_TESTID,
  PANEL_RESOLVING_SENTENCE,
  type PanelKindBinding,
  PanelReason,
} from "@/lib/panel-kinds";
import { type Panel, panelsStore, usePanelsStore } from "@/lib/stores/panels";
import { panelKindOf, useShellRegistry } from "@/lib/stores/shell-registry";
import { cn } from "@/lib/utils";
import {
  openWithForProfileEntry,
  type ResolvedViewer,
  type ViewerFile,
  viewerComponentFor,
} from "@/lib/viewers";

/** Every bound kind, in the table's fixed order: the order the frame calls their hooks. */
const PANEL_KIND_ENTRIES = Object.entries(PANEL_KINDS);

/** The accessible name of the strip itself. */
export const PANEL_STRIP_LABEL = "Open panels";

/** What the one panel a fresh keeper starts with says. Not an error: nothing is
 *  wrong, nothing has been opened yet, and the sentence says which. */
export const PANEL_EMPTY_SENTENCE = "Nothing is open here yet. Click a file to open it.";

/** The close control on a panel. The last panel has none — see
 *  {@link "@/lib/stores/panels"}'s `closePanel`; a control that refuses on
 *  activation is worse than a control that is not there. */
export const PANEL_CLOSE_LABEL = "Close panel";

/**
 * The fold control, in both of its states (Story 46.13, FR-217).
 *
 * Two labels rather than one toggle word, because the accessible name of a
 * control should say what pressing it does. The `aria-expanded` on the button
 * says which state it is in; the name says which way it goes.
 *
 * A folded panel keeps its place in the strip and its target, and gives up its
 * width. That is what makes it a different act from closing: the last panel may
 * be folded, because the control that undoes it is sitting where the panel was.
 */
export const PANEL_FOLD_LABEL = "Fold panel";
export const PANEL_UNFOLD_LABEL = "Unfold panel";

/** What a panel whose profile is gone says. Distinct from the drive being out:
 *  the folder was removed from keeper, and plugging anything in will not
 *  bring it back. */
export const PANEL_NO_PROFILE_SENTENCE =
  "The folder this file was in is no longer set up in keeper.";

/**
 * What a panel says for a target this build has no way to show.
 *
 * Reached only by a `recording` target today: nothing in wave 1 opens one, and
 * Story 45.19 is where the Recording surface starts producing them. The panel
 * says so and keeps its place rather than rendering an empty frame — the same
 * rule the registry applies to an unbound viewer id, and for the same DW-172
 * reason: a silent blank pane is a defect nobody can see.
 */
export const PANEL_UNSUPPORTED_SENTENCE = "keeper cannot show a recording in a panel yet.";

/** Test id for one panel frame, suffixed with the panel's id. */
export const PANEL_TESTID = "panel";

/** The words a panel and its kinds share live in `@/lib/panel-kinds`; the strip
 *  re-exports them because they are its words too. */
export { PANEL_NO_VAULT_SENTENCE, PANEL_REASON_TESTID, PANEL_RESOLVING_SENTENCE };

/** The last segment of a profile-relative path — the file's own name.
 *
 * Splitting a relative path is not joining a root: AD-65 forbids the frontend
 * composing a location, and this composes nothing. It is used only to name a
 * file that could NOT be resolved, where there is no `FilesEntryVm` to take a
 * name off. */
function fileNameOf(relativePath: string): string {
  const at = relativePath.lastIndexOf("/");
  return at === -1 ? relativePath : relativePath.slice(at + 1);
}

/** The folder a profile-relative path sits in, `""` for the profile root. The
 *  argument `sync_browse` takes to list the directory this file should be in. */
function parentOf(relativePath: string): string {
  const at = relativePath.lastIndexOf("/");
  return at === -1 ? "" : relativePath.slice(0, at);
}

/** What a panel says when its folder listed and its file was not in it. Names
 *  the file, because "not found" without a name is a sentence about nothing. */
export function panelFileGoneSentence(name: string): string {
  return `keeper could not find ${name} in that folder any more.`;
}

/** What resolving a file target produced. */
type FileResolution =
  | { readonly status: "resolving" }
  | { readonly status: "resolved"; readonly entry: FilesEntryVm }
  | { readonly status: "unresolved"; readonly reason: string };

/** Turn one listing into this panel's answer about one file in it. */
function resolveFrom(listing: FilesListingVm, relativePath: string): FileResolution {
  if (listing.state !== "listed" || listing.entries === null) {
    return {
      status: "unresolved",
      // Rust composed this sentence for exactly this state and the Files tree
      // shows the same one; the fallback covers a state that carries none.
      reason: listing.detail ?? panelFileGoneSentence(fileNameOf(relativePath)),
    };
  }
  const entry = listing.entries.find((candidate) => candidate.relativePath === relativePath);
  if (entry === undefined) {
    return { status: "unresolved", reason: panelFileGoneSentence(fileNameOf(relativePath)) };
  }
  return { status: "resolved", entry };
}

/**
 * Resolve a file target against what is on disk right now.
 *
 * Lists the file's own folder rather than asking for the file, because
 * `sync_browse` is the ONE directory reader (AD-74) and it already carries the
 * containment rule, the volume check and the Rust-composed sentence for every
 * way a folder can fail to be readable. A second command that stat'ed one path
 * would be a second place those rules live.
 *
 * **Lifted into {@link PanelFrame} by Story 53.3, exactly as
 * {@link noteVaultReason} was by 50.1 and for the same reason**: two decisions
 * now turn on this answer and they must not be able to disagree — what the body
 * draws, and whether this panel draws a header row at all. `null` for a target
 * that is not a file, and `null` while the panel is folded, which is what keeps
 * a folded panel from reading a directory nobody can see (its body is unmounted,
 * so this used to stop happening by construction).
 */
function useFileResolution(target: PanelTargetVm | null, folded: boolean): FileResolution | null {
  const profileId = target?.kind === "file" ? target.profileId : null;
  const relativePath = target?.kind === "file" ? target.relativePath : null;
  const [resolution, setResolution] = useState<FileResolution | null>(null);

  useEffect(() => {
    if (profileId === null || relativePath === null || folded) {
      setResolution(null);
      return;
    }
    let live = true;
    setResolution({ status: "resolving" });
    syncBrowse(profileId, parentOf(relativePath))
      .then((listing) => {
        if (live) {
          setResolution(resolveFrom(listing, relativePath));
        }
      })
      .catch((error: unknown) => {
        logFailure("panel.resolveFile")(error);
        if (live) {
          setResolution({
            status: "unresolved",
            // Rust words a refused or unknown profile; anything else is shown
            // as it arrived rather than replaced with a guess.
            reason: isIpcError(error) ? error.message : PANEL_NO_PROFILE_SENTENCE,
          });
        }
      });
    return () => {
      live = false;
    };
  }, [profileId, relativePath, folded]);

  return resolution;
}

/**
 * What a file panel has to show, once its folder has answered (Story 53.3).
 *
 * The pair of states a body can render, and the union is what makes the frame's
 * one decision expressible: only `resolved` can carry a viewer, and only a
 * viewer can promise a header row. `null` — the absence of this whole value — is
 * the resolution still being in flight, or a target that is not a file, or a
 * folded panel that is reading nothing.
 */
type FilePanelView =
  | { readonly status: "unresolved"; readonly reason: string }
  | { readonly status: "resolved"; readonly view: ResolvedViewer & { readonly file: ViewerFile } };

/**
 * One resolved file, ready to hand to the registry (Story 53.3).
 *
 * Built where the resolution is now read, so the frame and the body cannot end
 * up holding two `ViewerFile`s for one row — and so the registry is asked once
 * per resolution rather than once per body render. The decision the frame needs
 * from it is {@link ResolvedViewer.ownsHostRow}; the body needs everything else.
 */
function viewerFor(profileId: string, entry: FilesEntryVm): ResolvedViewer & { file: ViewerFile } {
  const file: ViewerFile = {
    name: entry.name,
    kind: entry.kind,
    relativePath: entry.relativePath,
    profileId,
    // Rust composed it; the panel only passes it on, and only as an action's
    // argument (AD-65). A panel restored where the drive is out never gets this
    // far, so no viewer is ever handed a stale absolute path.
    absolutePath: entry.absolutePath,
    sizeLabel: entry.size?.label ?? null,
    openWith: openWithForProfileEntry(profileId, entry.relativePath),
    // AD-102's standing sentence for a file keeper will write and does not
    // manage. Composed in Rust and carried on the listing row, so the panel
    // neither words it nor decides when it applies.
    writeCaveat: entry.write.caveat,
    // And the one-line form of it, composed in Rust beside the other (Story
    // 53.3): the surface folds the sentence, and never by clipping it.
    writeCaveatShort: entry.write.caveatShort,
    // And the other verdict on the same row: why keeper will not write HERE.
    // `reason` is `Some` exactly when `writable` is false, so the conditional
    // is reading the pair as Rust guarantees it rather than defending against
    // it. The workspace fence (AD-113) arrives this way — `sync_browse` builds
    // the scope with the profile's sessions zone named, so a `workspace/` file
    // is refused on the listing, before any surface offers to edit it.
    writeRefusal: entry.write.writable ? null : entry.write.reason,
  };
  return { ...viewerComponentFor(file), file };
}

/** A file target: resolved by the frame above, drawn by the registry. `frame` is
 *  the host's controls, non-null only when the resolved viewer promised to draw
 *  a row for them (Story 53.3). */
function FilePanelBody({
  view,
  frame,
}: {
  view: ResolvedViewer & { file: ViewerFile };
  frame: ReactNode;
}) {
  return <view.Component file={view.file} entry={view.entry} frame={frame} />;
}

const reportedKinds = new Set<string>();

/**
 * A target this build cannot show: the sentence, and keeps its place. A kind
 * the registry declares with no component (`recording`) says only that; a kind
 * whose component no binding answers — or one the registry does not declare —
 * is a defect, logged once per document (124.3-AC6).
 */
function UnsupportedPanel({ kind, unbound }: { kind: string; unbound: boolean }) {
  useEffect(() => {
    if (unbound && !reportedKinds.has(kind)) {
      reportedKinds.add(kind);
      logFailure("panel.unboundKind")(new Error(`no panel is bound to the kind "${kind}"`));
    }
  }, [kind, unbound]);
  return <PanelReason reason={PANEL_UNSUPPORTED_SENTENCE} />;
}

/** What one panel is showing.
 *
 *  `kindResolution`, `fileView` and `frame` are all the FRAME's answers, decided
 *  above so that the frame knows whether the thing below it is going to draw the
 *  panel's header row. `frame` is non-null for exactly one of them at a time —
 *  see {@link PanelFrame} — and whichever body is not drawing the row ignores it.
 *
 *  A `file` is the strip's own kind; every other kind is looked up in the
 *  registry and drawn by its binding (`src/lib/contributions/panels.tsx`). */
function PanelBody({
  panelId,
  target,
  emptySentence,
  declared,
  bound,
  kindResolution,
  fileView,
  frame,
}: {
  panelId: string;
  target: PanelTargetVm | null;
  emptySentence: string;
  declared: RegistryPanelKindVm | undefined;
  bound: PanelKindBinding<unknown> | undefined;
  kindResolution: unknown;
  fileView: FilePanelView | null;
  frame: ReactNode;
}) {
  if (target === null) {
    return <PanelReason reason={emptySentence} />;
  }
  if (target.kind === "file") {
    // `null` is the resolution not having landed yet, or having failed: the
    // frame holds the sentence for both, because the same answer decides
    // whether it kept its own row.
    if (fileView === null) {
      return <PanelReason reason={PANEL_RESOLVING_SENTENCE} />;
    }
    if (fileView.status === "unresolved") {
      return <PanelReason reason={fileView.reason} />;
    }
    return <FilePanelBody view={fileView.view} frame={frame} />;
  }
  if (bound === undefined) {
    return (
      <UnsupportedPanel
        kind={target.kind}
        unbound={declared === undefined || declared.component !== null}
      />
    );
  }
  // Called, not mounted: the element it returns is the kind's own body, so a
  // retarget within the kind keeps that body and its editor.
  return bound.body({ panelId, target, resolution: kindResolution, frame });
}

/** What the panel's header calls it, and what its folded spine reads.
 *
 *  A file by its own name; any other kind by what its binding answers — a
 *  note's own title, a run's task — or else the kind's declared fallback name
 *  ("Note", "Recording"). */
function panelName(
  target: PanelTargetVm | null,
  declared: RegistryPanelKindVm | undefined,
  bound: PanelKindBinding<unknown> | undefined,
  resolution: unknown,
): string {
  if (target === null) {
    return "Panel";
  }
  if (target.kind === "file") {
    return fileNameOf(target.relativePath);
  }
  return bound?.name(target, resolution) ?? declared?.fallbackName ?? "Panel";
}

/**
 * One panel: a header that names it, folds it and can close it, and the target
 * below.
 *
 * # Folded is a different frame, not a hidden body
 *
 * A folded panel renders **no** {@link PanelBody}, and that is deliberate rather
 * than incidental. A body kept mounted behind `hidden` would keep its
 * subscriptions, its `sync_browse` and its editor buffer alive, which is exactly
 * the cost the reader was trying to reclaim — and for a note panel it would keep
 * a document mirror open over a note nobody can see. It also drops `flex-1` and
 * the 280px floor, because the whole visible point of folding is that the
 * neighbours get the width.
 *
 * The header is {@link PaneHeader} (AD-104): identity absorbs the slack, the
 * actions sit last. A panel has no status element yet, so it passes none — see
 * that module for why an empty reserved slot is not the same thing as no slot.
 * Panels are `flex-1` inside a horizontally scrolling strip, so this header gets
 * NARROWER than the note editor's rather than wider, which is the regime the
 * shrink rules were written for.
 *
 * # And no header at all when what is below draws one
 *
 * Story 50.1 for a note, Story 53.3 for a file: the surface inside already draws
 * a row naming the same thing, so the panel hands its controls down instead of
 * drawing a second band above them. The two cases differ only in how the answer
 * is reached — a note's is a pure store read, and a file's is the folder listing
 * plus the registry's answer about what will draw it — and they meet in one
 * `frame` node so a note panel and a file panel cannot come to offer different
 * chrome.
 *
 * **The row is given up only when the thing below has PROMISED to draw one.** A
 * `.pdf` resolves to a viewer with no chrome; a listing that has not landed yet
 * and one that failed are sentences, and a sentence carries no fold and no
 * close. `ownsHostRow` is the registry's promise (`components.tsx`), read here
 * and never guessed at from a format — and `savable` is deliberately NOT part of
 * this decision, because it is decided inside the frame from a read that has not
 * happened yet. A frame handed the controls draws the row in every state,
 * including the four in which it used to draw none.
 */
function PanelFrame({
  panel,
  active,
  closable,
  emptySentence,
}: {
  panel: Panel;
  active: boolean;
  closable: boolean;
  emptySentence: string;
}) {
  const registry = useShellRegistry((s) => s.registry);
  // Every bound kind's resolution hook, for every panel, in the binding table's
  // fixed order (124.3): each answers `null` unless the target is its kind, so a
  // panel retargeted from a file to a note and back keeps the rules of hooks —
  // the shape this frame had with one unconditional hook per kind.
  const resolutions = new Map<string, unknown>();
  for (const [component, kind] of PANEL_KIND_ENTRIES) {
    // biome-ignore lint/correctness/useHookAtTopLevel: a frozen module-level table, so every render of every frame calls the same hooks in the same order; the loop is the unconditional call the frame made per kind before 124.3.
    resolutions.set(component, kind.useResolution(panel.target, panel.folded));
  }
  const declared = panel.target === null ? undefined : panelKindOf(registry, panel.target.kind);
  const component = declared?.component ?? null;
  const bound =
    component === null || component === HOST_PANEL_KIND ? undefined : PANEL_KINDS[component];
  const kindResolution = component === null ? null : (resolutions.get(component) ?? null);
  // Story 50.1: a note panel draws NO header of its own. The editor below it
  // already draws a row that says which note, where it lives and what can be
  // done to it. So the panel hands its two controls down instead of drawing a
  // row to hold them — only when the editor is what is going to be there,
  // though: a note whose vault is gone shows a sentence, and a sentence cannot
  // carry a fold or a close. The kind answers it (`ownsRow`), from the same
  // resolution its body draws from, so the two cannot disagree.
  const kindOwnsRow = bound?.ownsRow(kindResolution) === true;
  // Story 53.3's half of the same rule, and the reason the resolution moved up
  // here: `ownsHostRow` is only knowable once the folder has answered and the
  // registry has said what draws the row it answered with.
  const fileResolution = useFileResolution(panel.target, panel.folded);
  const fileProfileId = panel.target?.kind === "file" ? panel.target.profileId : null;
  const fileView = useMemo<FilePanelView | null>(() => {
    if (fileResolution === null || fileProfileId === null) {
      return null;
    }
    if (fileResolution.status === "resolving") {
      return null;
    }
    return fileResolution.status === "unresolved"
      ? { status: "unresolved", reason: fileResolution.reason }
      : { status: "resolved", view: viewerFor(fileProfileId, fileResolution.entry) };
  }, [fileResolution, fileProfileId]);
  const fileOwnsRow = fileView?.status === "resolved" && fileView.view.ownsHostRow;
  const name = panelName(panel.target, declared, bound, kindResolution);
  const FoldGlyph = panel.folded ? FOLD_STRIP.unfoldIcon : FOLD_STRIP.foldIcon;
  // Folded, the tooltip and the accessible name are ONE string and it carries
  // the panel's name, because a folded panel has nothing else on screen: a
  // pointer that hovered a bare chevron would learn only that the strip folds,
  // not which of four files this one is. Open, the panel names itself an inch
  // to the left, so the control only has to say what it does. Whichever it is,
  // the hint and `aria-label` are the same words — a control whose tooltip and
  // whose spoken name disagree cannot be operated by anyone saying what they
  // see (WCAG 2.5.3), and with the text gone the tooltip IS the visible label.
  const foldName = panel.folded ? `${PANEL_UNFOLD_LABEL}: ${name}` : PANEL_FOLD_LABEL;
  const fold = (
    <IconHint label={foldName}>
      <Button
        type="button"
        variant="ghost"
        size={FOLD_STRIP.headControlSize}
        // The name says which way the control goes; `aria-expanded` says where it
        // is now.
        aria-expanded={!panel.folded}
        aria-label={foldName}
        className="shrink-0"
        onClick={() => panelsStore.getState().toggleFold(panel.id)}
      >
        <FoldGlyph aria-hidden="true" />
      </Button>
    </IconHint>
  );
  const close = closable ? (
    <IconHint label={PANEL_CLOSE_LABEL}>
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        aria-label={PANEL_CLOSE_LABEL}
        className="shrink-0"
        onClick={() => panelsStore.getState().closePanel(panel.id)}
      >
        <X aria-hidden="true" />
      </Button>
    </IconHint>
  ) : null;
  // Story 45.21. A file only: a note panel's Export is in the editor's own
  // Actions menu, which is the surface that can flush the buffer before the
  // bytes are read off the disk. Two Export controls over one note, one of which
  // exported the last autosave, is the shape this placement exists to refuse.
  // Since 124.3 it is a fill of the file panel's own slot, not the strip's
  // import: whoever declares a file action appears here, before fold and close.
  const fileActions =
    panel.target?.kind === "file" ? (
      <Slot
        id={PANEL_FILE_ACTIONS_SLOT}
        props={{ profileId: panel.target.profileId, relativePath: panel.target.relativePath }}
        fills={PANEL_FILE_ACTIONS}
      />
    ) : null;
  // What the PANEL's controls are, wherever the row that carries them is drawn
  // — this frame's own header, the note editor's, or the file frame's. One node
  // either way, so a note panel and a file panel cannot come to offer different
  // chrome.
  //
  // Export travels with them for a FILE and not for a note, which is the same
  // rule as when this row was the panel's own: the control belongs to whoever
  // can read the bytes off the disk, and for a note that is the editor.
  const frame = (
    <>
      {fileActions}
      {fold}
      {close}
    </>
  );
  // Which surface below is drawing this panel's row, if either. At most one, and
  // the node goes to whichever it is: `PanelBody` hands it to the body it draws,
  // and a body that draws no row ignores it.
  const handedDown = kindOwnsRow || fileOwnsRow ? frame : null;
  return (
    <section
      aria-label={name}
      data-testid={`${PANEL_TESTID}-${panel.id}`}
      data-active={active ? "true" : undefined}
      data-folded={panel.folded ? "true" : undefined}
      data-fold-strip={panel.folded ? FOLD_STRIP_SLOT : undefined}
      // Clicking anywhere in a panel focuses it, which is what makes the next
      // single click in the browser replace THIS panel rather than the one that
      // happened to be focused before.
      //
      // Both presses, and that is not belt-and-braces. A surface inside a panel
      // may cancel its own `pointerdown` — the task board does, to stop WebKit
      // anchoring a text selection under a drag (`task-board.tsx`) — and a
      // cancelled `pointerdown` sets the platform's PREVENT MOUSE EVENT flag, so
      // NO `mousedown` is dispatched at all and this ancestor never hears one. It
      // suppresses the default focus action too, so `onFocusCapture` cannot cover
      // either: no focus event fires. Left on `mousedown` alone, pressing a card
      // in an unfocused panel opened its note into whichever panel `activeId`
      // still pointed at. `focusPanel` is idempotent, so the pair costs a second
      // store read on a press that does fire both.
      onFocusCapture={() => panelsStore.getState().focusPanel(panel.id)}
      onPointerDown={() => panelsStore.getState().focusPanel(panel.id)}
      onMouseDown={() => panelsStore.getState().focusPanel(panel.id)}
      className={cn(
        "flex h-full flex-col overflow-hidden border-border border-r bg-background last:border-r-0",
        // A folded panel is a folded strip, and it is now the same 48px as
        // every other one (`fold-strip.tsx`). `w-auto` made its width a
        // consequence of whatever its one button happened to measure — the
        // only one of the four that nothing measured, and the reason four
        // strips side by side were not the same width.
        panel.folded
          ? cn(FOLD_STRIP.widthClass, "shrink-0 grow-0")
          : cn(PANEL_MIN_WIDTH_CLASS, PANEL_BOX_MIN_WIDTH_CLASS, "flex-1"),
        // The active mark is the ring. An inset ring draws on all four sides,
        // so on top of this panel's own trailing edge the right side would be
        // 2px while the other three are 1px — the panel cancels its border
        // rather than growing an edge, and DESIGN.md's hairline holds.
        active && "border-r-transparent ring-1 ring-ring ring-inset",
      )}
    >
      {panel.folded ? (
        // Folded: the control that undoes it, and the panel's name down the
        // strip. No body — see this function's header for why a folded panel
        // unmounts rather than hides.
        //
        // The band is {@link FoldStripHead}, which is this head, the drawer's
        // and every surface column's: 40px, DESIGN.md's `pane-header`, ending
        // in the rule that runs across every pane beside it. It used to be
        // spelled here, and the OTHER THREE strips were the ones that got it
        // wrong — 44px, with their divider 8px lower. `fold-strip.tsx` owns
        // the sum now, so there is nowhere left for the four to disagree.
        <>
          <FoldStripHead className="justify-center">{fold}</FoldStripHead>
          <FoldStripName name={name} />
        </>
      ) : kindOwnsRow || fileOwnsRow ? null : (
        <PaneHeader
          // No `border-b` and no `py-*`: `PaneHeader` owns its own bottom edge
          // and its own 40px height, and spelling either here draws it twice.
          className="px-3"
          // File viewers own their outline heading; a run's heading belongs here.
          identity={
            bound?.heading ? (
              <h2 className="min-w-0 truncate text-title font-semibold leading-5">{name}</h2>
            ) : (
              <span className={FOLD_STRIP.titleClass}>{name}</span>
            )
          }
          actions={frame}
        />
      )}
      {panel.folded ? null : (
        <div className="min-h-0 flex-1 overflow-auto">
          <PanelBody
            panelId={panel.id}
            target={panel.target}
            emptySentence={emptySentence}
            declared={declared}
            bound={bound}
            kindResolution={kindResolution}
            fileView={fileView}
            // Handed to every body and consumed by exactly one: the note editor
            // or the file frame, whichever is drawing this panel's row. A body
            // that draws no row ignores it and the row above is this frame's.
            frame={handedDown}
          />
        </div>
      )}
    </section>
  );
}

/**
 * Every open panel, left to right.
 *
 * `emptySentence` is the one thing the host gets to say, and it exists because
 * the strip has two hosts since Story 46.12. The default names the gesture that
 * fills a panel in the Files surface; the Notes surface passes its own, because
 * "click a file to open it" is the wrong instruction beside a list of notes and
 * a first-run panel is the very first thing either surface shows. It is a prop
 * threaded to the frame rather than a module default or a store value, so the
 * sentence depends on which surface is rendering and not on which one mounted
 * last.
 */
/**
 * The narrowest an open panel is allowed to be, as a class so the panel and the
 * strip that must hold one of them cannot disagree about the number.
 *
 * 280 is where a document panel stops being readable: the header's identity
 * group and its first action, or a line of prose at the body's font size.
 */
export const PANEL_MIN_WIDTH_CLASS = "min-w-[280px]";

/** The same floor in a pane's own box (`src/lib/room/pane-width.tsx`), whose narrowest is 648px:
 * two folded strips and the 280px of an open assistant leave a note 272. */
export const PANEL_BOX_MIN_WIDTH_CLASS = "in-data-[pane-box]:min-w-[272px]";

/** The same number as a flex basis, so the strip claims it rather than
 * receiving whatever is left. */
export const PANEL_BASIS_CLASS = "basis-[280px]";

export function PanelStrip({
  emptySentence = PANEL_EMPTY_SENTENCE,
  face,
  style,
}: {
  emptySentence?: string;
  face?: string;
  style?: CSSProperties;
}) {
  const panels = usePanelsStore((s) => s.panels);
  const activeId = usePanelsStore((s) => s.activeId);
  return (
    <section
      aria-label={PANEL_STRIP_LABEL}
      data-face={face}
      style={style}
      // `flex-1 min-w-0` was `flex: 1 1 0%` with no floor, and that is two
      // things at once: a scaled shrink factor of `1 x 0 = 0`, so the strip
      // never takes a share of a deficit, and a basis of zero, so it only ever
      // receives what the columns beside it did not want. The surface columns
      // therefore never had to give, and the panel got `surface - 560` however
      // little that was — 120px at the smallest window this app allows, with a
      // 280px panel inside it overflowing into the scroller below.
      //
      // A basis and a floor of one panel make the strip a claimant instead: the
      // columns give first, down to their own floors, and the note keeps a
      // width worth reading. Several panels still scroll inside here, which is
      // this element's other job and is unchanged.
      // `grow shrink basis-…` rather than `flex-1` and a basis beside it: those
      // two are one property and one shorthand at equal specificity, so which
      // wins is decided by the order Tailwind happens to emit them in, not by
      // the order they are written here. Three explicit properties cannot
      // disagree.
      className={cn(
        "flex shrink grow overflow-x-auto",
        PANEL_BASIS_CLASS,
        PANEL_MIN_WIDTH_CLASS,
        PANEL_BOX_MIN_WIDTH_CLASS,
      )}
    >
      {panels.map((panel) => (
        <PanelFrame
          key={panel.id}
          panel={panel}
          active={panel.id === activeId}
          // The last panel cannot be closed, so it does not offer to be.
          closable={panels.length > 1}
          emptySentence={emptySentence}
        />
      ))}
    </section>
  );
}
