/**
 * What the River view asks of keeper's shell (journey E02 S4, RJ/AD-14): a node's own window and the
 * leaf viewer over the device's files cache. The desktop binding supplies it
 * (`src/lib/contributions/journey-shell.tsx`); the Web UI's binding does not, so the journey chunk
 * imports no shell command and the extension page bundles none (`check:web-extension`).
 */
import type { ComponentType } from "react";
import type { LeafViewerProps } from "./leaf-viewer";

export interface JourneyShell {
  /** Open (or focus) the node a `keeper://view/journey?focus=…` link focuses in its own window. */
  openWindow(link: string, title: string): Promise<unknown>;
  /** The floating viewer a leaf opens in (loaded on demand). */
  LeafViewer: ComponentType<LeafViewerProps>;
}
