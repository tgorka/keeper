/**
 * What the River view asks of keeper's shell (journey E02 S4, RJ/AD-14): a node's own window and the
 * leaf viewer over the device's files cache. The desktop binding supplies it
 * (`src/lib/contributions/journey-shell.tsx`); the Web UI's binding does not, so the journey chunk
 * imports no shell command and the extension page bundles none (`check:web-extension`).
 */
import type { ComponentType } from "react";
import type { LeftOutPort } from "@/hooks/use-left-out";
import type { DeletePlanVm } from "@/lib/ipc/gen/DeletePlanVm";
import type { DrivePictures } from "./drive-icons";
import type { LeafViewerProps } from "./leaf-viewer";
import type { PlacesPort } from "./places/contract";

/**
 * keeper's own window's bridges for drive file/folder organisation (`keeper_files::organise`). A
 * detached journey window has none (`window_gate.rs`): it goes through the Core API, which deletes
 * no folder that is not empty.
 */
export interface JourneyFilesShell {
  rename(domain: string, drive: string, path: string, name: string): Promise<string>;
  deletePlan(domain: string, drive: string, path: string): Promise<DeletePlanVm>;
  delete(domain: string, drive: string, path: string): Promise<void>;
}

export interface JourneyShell {
  /**
   * Open (or focus) the node a `keeper://view/journey?focus=…` link focuses in its own window:
   * the river map (`"river"`, default) or a standalone file viewer window (`"file"`, 0.14.2).
   */
  openWindow(link: string, title: string, mode?: "river" | "file"): Promise<unknown>;
  /**
   * Whether this host supports standalone OS file viewer windows (`true` on desktop, `false` on
   * phones where leaves open in the in-app `LeafViewer` dialog instead; 0.14.2 review H1).
   * Defaults to `true` when omitted so test shells exercise desktop standalone windows.
   */
  canOpenFileWindow?(): boolean;
  /** Desktop drive-organise bridges (subtree delete, Rust delete plans, validated rename). */
  files?: JourneyFilesShell;
  /**
   * What a drive leaves out of the search (D-60), for a stone's menu. Absent in a node's own window and
   * on the web: the menu then says nothing of it.
   */
  leftOut?: LeftOutPort;
  /** The drives' own pictures (`drive-icons.ts`), from the device's files. */
  pictures?: DrivePictures;
  /**
   * The person's pins, saved searches and seen notices, and what each feature of keeper says now
   * (epic-journey-places). Absent on the web: no flag stands there, Back and Forward still do.
   */
  places?: PlacesPort;
  /**
   * Show the drive's file a `keeper://` link names where keeper shows files, for one that is no node
   * of the map (epic-journey-search, E05-REQ-07): a window opens nodes alone. Answers whether it did.
   * Absent where there is no such place.
   */
  openLink?(link: string): Promise<boolean>;
  /** The leaf viewer component (used by standalone file windows, mobile fallback and tests). */
  LeafViewer: ComponentType<LeafViewerProps>;
}
