/**
 * Icon id → glyph (story 124.2, MA/AD-9).
 *
 * A view contribution names its glyph by the lucide icon's kebab-case name;
 * this table is the one place such a name becomes a component.
 *
 * `src/test/contribution-bindings.test.ts` fails on an icon the registry names
 * and this table does not bind, and on a binding no view names.
 */
import {
  Archive,
  Cable,
  Film,
  FolderSync,
  FolderTree,
  Hexagon,
  House,
  Library,
  type LucideIcon,
  MessageSquare,
  MonitorDot,
  NotebookPen,
  Settings,
  Square,
  Stamp,
  WavesHorizontal,
  Waypoints,
} from "lucide-react";
import { logFailure } from "@/lib/failure";

/** Icon id (the lucide name) → its component. */
export const ICONS: Readonly<Record<string, LucideIcon>> = {
  house: House,
  "message-square": MessageSquare,
  archive: Archive,
  // `Hexagon` because an agent is drawn in the identity's hexagonal cell
  // everywhere it appears, and the Agents row lists exactly the rooms agents
  // speak in.
  hexagon: Hexagon,
  // `Stamp`, not `Inbox`, for Approvals. Every other row names its CONTENT —
  // messages, an archive, files, notes — while a tray names the box they
  // arrive in, and approving is an act of consent rather than a container. And
  // `inbox` is the view id of *Chats*, so the glyph and the route name pointed
  // at different rows.
  stamp: Stamp,
  // `Cable`, not `Radio`, for Bridges. `Radio` was drawn twice in one window —
  // here and on the NETWORKS group header, which keeps it — and one glyph
  // standing for two concepts stands for neither. A bridge is a link between
  // two systems, and up-or-down on that link is what the row's lamp reports.
  cable: Cable,
  // `MonitorDot`, not `Video`, for Recording. A camcorder in a messenger reads
  // "video call" and says nothing about the SCREEN this feature records, and
  // beside Recordings' `Film` it was a rounded rectangle beside a rounded
  // rectangle. The two now differ by KIND: a display in the act of capturing
  // against the strip the captures end up on.
  "monitor-dot": MonitorDot,
  film: Film,
  "folder-sync": FolderSync,
  "folder-tree": FolderTree,
  "notebook-pen": NotebookPen,
  // Keeperbook: a shelf of notebooks, beside the one notebook Notes is.
  library: Library,
  waypoints: Waypoints,
  // The graph module's River view (journey E02): the drive walked as a river.
  // lucide's `waves` is an alias of this one; the map holds icons by their own name.
  "waves-horizontal": WavesHorizontal,
  settings: Settings,
};

const reported = new Set<string>();

/**
 * The glyph bound to `id`. An unbound id draws a plain square and is logged
 * once per document: the row stays reachable by its name, and the log says
 * which binding is missing.
 */
export function iconFor(id: string): LucideIcon {
  const icon = ICONS[id];
  if (icon !== undefined) {
    return icon;
  }
  if (!reported.has(id)) {
    reported.add(id);
    logFailure("shell.unboundIcon")(new Error(`no glyph is bound to the icon id "${id}"`));
  }
  return Square;
}
