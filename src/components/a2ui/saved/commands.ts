/**
 * The two commands of saved panels (D-125), as keeper's palette, menu and cheat sheet have them: what
 * `Save state` in the bar does, for the panel that was used last, and every saved state this device knows.
 */
import { toast } from "sonner";
import { barInUse } from "./open-bars";

export const NO_PANEL_SENTENCE = "No agent surface is open on the screen.";

export function saveStateCommand(): void {
  const bar = barInUse();
  if (bar === null) toast(NO_PANEL_SENTENCE);
  else bar.save();
}

export async function savedStatesCommand(): Promise<void> {
  (await import("./every-panel")).openEveryPanel();
}
