/**
 * What the River view asks of keeper's shell (journey E02 S4, RJ/AD-14): a node's own window and the
 * leaf viewer over the device's files cache. The desktop binding supplies it
 * (`src/lib/contributions/journey-shell.tsx`); the Web UI's binding does not, so the journey chunk
 * imports no shell command and the extension page bundles none (`check:web-extension`).
 */
import type { ComponentType } from "react";
import type { LeafViewerProps } from "./leaf-viewer";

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
  /** The leaf viewer component (used by standalone file windows, mobile fallback and tests). */
  LeafViewer: ComponentType<LeafViewerProps>;
}
