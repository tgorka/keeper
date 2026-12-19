/**
 * Agent surfaces, at the app root (A2UI/AD-12, AD-13; E03.1b REQ-05).
 *
 * Starts the app's one A2UI mirror and its opener once per document, and only when the shell
 * registry lists the `a2ui` panel kind: macOS and Linux with an open store. Elsewhere — a phone, a
 * store that did not open, a registry that has not answered — nothing starts and no build calls a
 * command it lacks (D10). Never stopped: one subscription lives with the document, and the shell
 * has no unsubscribe (D3).
 */
import { useEffect } from "react";
import { startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import { A2UI_PANEL_KIND } from "@/lib/stores/a2ui-transport";
import { panelKindOf, useShellRegistry } from "@/lib/stores/shell-registry";

export function useA2uiSurfaces(): void {
  const listed = useShellRegistry(
    (state) => panelKindOf(state.registry, A2UI_PANEL_KIND) !== undefined,
  );
  useEffect(() => {
    if (listed) {
      startA2uiSurfaces();
    }
  }, [listed]);
}
