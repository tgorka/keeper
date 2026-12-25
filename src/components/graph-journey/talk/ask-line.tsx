/**
 * The folded conversation: one line on the near bank that is always there, to write or to speak. It
 * opens nothing by itself, and what is dictated waits in the draft until the person sends it.
 */
import "./talk.css";
import { MessageCircle, Mic } from "lucide-react";
import {
  workspaceFoldAriaKeyShortcuts,
  workspaceFoldShortcutLabel,
} from "@/components/workspace/workspace-prefs";
import { usePlatformStore } from "@/lib/stores/platform";
import type { Rect } from "../layout";

export interface AskLineProps {
  bounds: Rect;
  name: string;
  onAsk(): void;
  /** Absent where keeper hears no microphone. */
  onSpeak?(): void;
}

export function AskLine({ bounds, name, onAsk, onSpeak }: AskLineProps) {
  const linux = usePlatformStore((state) => state.desktop?.chord === "linux");
  return (
    <div className="journey-ask" style={bounds}>
      <button
        type="button"
        className="journey-ask-write"
        data-talk-ask
        aria-expanded={false}
        aria-keyshortcuts={workspaceFoldAriaKeyShortcuts(linux)}
        title={`Ask ${name} (${workspaceFoldShortcutLabel(linux)})`}
        onClick={onAsk}
      >
        <MessageCircle className="size-4 shrink-0" aria-hidden />
        <span>Ask {name}</span>
      </button>
      {onSpeak !== undefined && (
        <button
          type="button"
          className="journey-ask-speak"
          aria-label={`Dictate to ${name}`}
          title="Dictate a message"
          onClick={onSpeak}
        >
          <Mic className="size-4" aria-hidden />
        </button>
      )}
    </div>
  );
}
