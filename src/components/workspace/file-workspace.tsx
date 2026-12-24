/**
 * In-app file workspace covering the river map (epic-open-and-read, story 1.3, CV/AD-8).
 *
 * Built as its own full-frame layout component rather than a wider modal dialog so story 1.5 can
 * dock a conversation panel into the right-hand `aside` slot without re-architecting the overlay.
 */
import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

export interface FileWorkspaceProps {
  /** Accessible name for the workspace region (typically the open file's title). */
  label: string;
  /** Primary file surface (e.g. `LeafViewer` in embedded mode). */
  children: ReactNode;
  /**
   * Optional docked panel at the right of the file (story 1.5: the file's conversation).
   * When omitted or null, the file surface spans the full workspace width.
   */
  aside?: ReactNode;
  /** Additional classes for the outer workspace container. */
  className?: string;
}

export function FileWorkspace({ label, children, aside, className }: FileWorkspaceProps) {
  return (
    <section
      aria-label={label}
      className={cn("journey-file-workspace", className)}
      data-testid="file-workspace"
      data-slot="file-workspace"
    >
      <div className="journey-file-workspace-main" data-slot="file-workspace-main">
        {children}
      </div>
      {aside != null && (
        <div className="journey-file-workspace-aside" data-slot="file-workspace-aside">
          {aside}
        </div>
      )}
    </section>
  );
}
