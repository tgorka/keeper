/**
 * Which drive a thing on the map is in: the drive's own small picture, or its first two letters.
 *
 * A drive's picture is a file of the drives themselves (`drive-icons.ts`), never of keeper. A mark
 * is drawn only while the map holds more than one drive, and says the drive's name to a screen
 * reader and on hover.
 */
import { AppWindow } from "lucide-react";
import { createContext, useContext } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { nodeLink } from "@/lib/links/keeper-link";
import { cn } from "@/lib/utils";
import { type Atlas, driveKey } from "./atlas";
import type { KeeperbookPort } from "./page-parts";

export interface DriveLook {
  atlas: Atlas | null;
  /** The drives off the map, by `driveKey`. */
  hidden: readonly string[];
  /** A drive's picture as an image address, by `driveKey`. */
  icons: ReadonlyMap<string, string>;
  /** The links of what other windows of keeper show now (epic-journey-places, E06-REQ-19). */
  elsewhere?: ReadonlySet<string>;
  /** What Keeperbook draws on this map, where keeper's shell brings it. */
  pages?: KeeperbookPort;
}

export const DriveLookContext = createContext<DriveLook>({
  atlas: null,
  hidden: [],
  icons: new Map(),
});

/** Two letters for a drive: "tg" for `tgdrive`. */
export function driveLetters(domain: string): string {
  const short = domain.replace(/drive$/, "");
  return (short === "" ? domain : short).slice(0, 2);
}

/** Colours a mark of letters may take (`river.css`). */
const TONES = 5;

/** The same colour for a drive every time. */
export function driveTone(domain: string): number {
  let sum = 0;
  for (const char of domain) sum = (sum * 31 + (char.codePointAt(0) ?? 0)) % 9973;
  return sum % TONES;
}

/** One drive's mark: its name is always beside it, in sight or for a screen reader. */
export function DriveMark({ drive }: { drive: DomainVm }) {
  const icon = useContext(DriveLookContext).icons.get(driveKey(drive));
  return (
    <span className="journey-drive-mark" data-drive={drive.domain} title={drive.domain}>
      {icon === undefined ? (
        <span className="journey-drive-letters" data-tone={driveTone(drive.domain)} aria-hidden>
          {driveLetters(drive.domain)}
        </span>
      ) : (
        <img src={icon} alt="" decoding="async" draggable={false} />
      )}
    </span>
  );
}

/** Another window of keeper shows node `id` now. */
function WindowMark({ id }: { id: string }) {
  const { atlas, elsewhere } = useContext(DriveLookContext);
  if (atlas === null || elsewhere === undefined || elsewhere.size === 0) return null;
  const open = atlas
    .foldersOf(id)
    .some((place) => elsewhere.has(nodeLink(place.drive.domain, place.id)));
  if (!open) return null;
  return (
    <span className="journey-window-mark" title="Open in another window">
      <AppWindow aria-hidden />
      <span className="sr-only">, open in another window</span>
    </span>
  );
}

/**
 * The drives node `id` is in, those on the map when any is; none on a map of one drive, or of the
 * root.
 */
export function useNodeDrives(id: string | null): readonly DomainVm[] {
  const { atlas, hidden } = useContext(DriveLookContext);
  if (id === null || atlas === null || !atlas.several || atlas.isRoot(id)) return [];
  const all = atlas.drivesOf(id);
  const on = all.filter((drive) => !hidden.includes(driveKey(drive)));
  // The search finds things in a drive that is off the map, when it is asked of that drive.
  return on.length === 0 ? all : on;
}

/** The marks of node `id`: the window that shows it, and the drives it is in ({@link useNodeDrives}). */
export function NodeDrives({ id }: { id: string }) {
  const drives = useNodeDrives(id);
  return (
    <>
      <WindowMark id={id} />
      {drives.length > 0 && (
        <span className="journey-drive-marks">
          <span className="sr-only">, in {drives.map((drive) => drive.domain).join(", ")}</span>
          {drives.map((drive) => (
            <DriveMark key={driveKey(drive)} drive={drive} />
          ))}
        </span>
      )}
    </>
  );
}

export interface DriveTogglesProps {
  /** The current stone: the last of its drives on the map cannot be taken off it. */
  id: string;
  /** Offer every drive of the map, not the stone's alone. */
  every: boolean;
  onToggle(drive: DomainVm): void;
}

/** The drives, each to take off the map or put back. */
export function DriveToggles({ id, every, onToggle }: DriveTogglesProps) {
  const { atlas, hidden } = useContext(DriveLookContext);
  if (atlas === null || !atlas.several) return null;
  const off = (drive: DomainVm) => hidden.includes(driveKey(drive));
  const own = atlas.drivesOf(id);
  const kept = own.filter((drive) => !off(drive));
  return (
    // biome-ignore lint/a11y/useSemanticElements: a group of toggles, not a form's fieldset.
    <div role="group" aria-label="Drives" className="journey-drive-toggles">
      {(every ? atlas.drives : own).map((drive) => {
        const missing = atlas.missing.includes(drive);
        const last = kept.length === 1 && driveKey(kept[0]) === driveKey(drive);
        return (
          <button
            key={driveKey(drive)}
            type="button"
            aria-pressed={!off(drive) && !missing}
            disabled={missing || last}
            className={cn("journey-drive-toggle", missing && "journey-drive-missing")}
            title={
              missing
                ? atlas.unreadable(drive)
                  ? `${drive.domain} could not be read`
                  : `${drive.domain} is not on this device`
                : off(drive)
                  ? `Show ${drive.domain}`
                  : last
                    ? drive.domain
                    : `Hide ${drive.domain}`
            }
            onClick={() => onToggle(drive)}
          >
            <DriveMark drive={drive} />
            <span className="journey-drive-name">{drive.domain}</span>
          </button>
        );
      })}
    </div>
  );
}
