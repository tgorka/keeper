/**
 * The Inspector of what is saved and is no node of the map (MW/AD-3): a kept search on its answer, a
 * feature on its own stone. There is nothing of the graph to read or edit, so it says what a press on
 * the flag or the command leads to, and changes the command.
 */
import { Info, X } from "lucide-react";
import { useId } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { isTyping } from "../layout";
import { namedFilters } from "../named-filters";
import { CommandRow, type CommandRowProps } from "./command-row";
import type { PlaceVm, SavedSearch } from "./contract";
import { PlaceGlyph } from "./icons";
import { nameOf } from "./kept-search-stone";

export interface SavedInspectorProps {
  saved: SavedSearch | PlaceVm;
  /** The drives on the map: a search of all of them is narrowed by none. */
  drives: readonly DomainVm[];
  command: CommandRowProps;
  onClose(): void;
}

/** What it is, and what a press leads to. */
function said(saved: SavedSearch | PlaceVm, drives: readonly DomainVm[]) {
  if ("question" in saved) {
    const { question, name } = saved;
    return {
      kind: "Kept search",
      title: name,
      icon: "bookmark" as const,
      leads: `What “${nameOf(question)}” finds now.`,
      more: namedFilters(question, drives)
        .map(({ label }) => label)
        .join(" · "),
    };
  }
  const { title, icon, folders } = saved;
  const leads =
    folders.length === 0
      ? "This stone."
      : "Its folder where that is one stone on this map, else this stone.";
  return { kind: "Feature", title, icon, leads, more: "" };
}

export function SavedInspector({ saved, drives, command, onClose }: SavedInspectorProps) {
  const heading = useId();
  const { kind, title, icon, leads, more } = said(saved, drives);
  return (
    <aside
      className="journey-water-inspector"
      data-expanded="false"
      aria-labelledby={heading}
      onKeyDown={(event) => {
        if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
        const closes = event.key.toLowerCase() === "i" && !isTyping(event.target);
        if (event.key !== "Escape" && !closes) return;
        event.preventDefault();
        onClose();
      }}
    >
      <div className="journey-water-inner">
        <header className="journey-water-head">
          <h2 className="journey-water-eyebrow">
            <Info className="size-3.5" aria-hidden />
            <span id={heading}>Inspector</span>
            <span className="journey-water-dot-sep" aria-hidden>
              ·
            </span>
            <span className="journey-water-cat">{kind}</span>
          </h2>
          <span className="journey-water-rule" aria-hidden />
          <div className="journey-water-head-actions">
            <button
              type="button"
              data-fold=""
              className="journey-water-btn"
              aria-label="Close inspector"
              title="Close (I)"
              onClick={onClose}
            >
              <X className="size-3.5" aria-hidden />
            </button>
          </div>
        </header>
        <CommandRow {...command} />
        <div className="journey-water-summary">
          <div className="journey-water-identity">
            <div className="journey-water-subject">
              <span className="journey-water-icon" aria-hidden>
                <PlaceGlyph icon={icon} className="size-5" />
              </span>
              <div className="min-w-0">
                <h3 className="journey-water-title" title={title}>
                  {title}
                </h3>
                <p className="journey-water-sub">{kind}</p>
              </div>
            </div>
          </div>
          <div className="journey-water-detail">
            <span className="journey-water-label">A press leads to</span>
            <p className="journey-water-prose">{leads}</p>
            {more !== "" && <p className="journey-water-quiet">{more}</p>}
          </div>
        </div>
      </div>
    </aside>
  );
}
