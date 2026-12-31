/**
 * `Ask about this…` at a saved state and at a panel that was saved (D-125, *On the River*): one line in the draft
 * of a new conversation, by the very door the map has for a stone (D-122). It holds the name on the drive and the
 * link, and nothing is sent. The person gave a state its name. A folder's they confirmed at the first save, and it
 * was proposed from the agent's title: so its words may be the agent's. No text and no value of the panel goes along.
 */
import { useEffect, useRef } from "react";
import {
  ASK_ABOUT,
  askAbout,
  askAboutHint,
  useCanAskAbout,
} from "@/components/graph-journey/ask-about";
import { Button } from "@/components/ui/button";
import { desktopConversation } from "@/lib/contributions/journey-companion-desktop";
import type { PanelSubject } from "@/lib/stores/a2ui-stone";
import { cn } from "@/lib/utils";

export function AskAboutThis({
  subject,
  onRefused,
  className,
}: {
  subject: PanelSubject;
  /** Why no conversation opened, to be said where this stands; `null` as it is asked anew. */
  onRefused: (sentence: string | null) => void;
  className?: string;
}) {
  const can = useCanAskAbout(desktopConversation);
  const stands = useRef(false);
  useEffect(() => {
    stands.current = true;
    return () => {
      stands.current = false;
    };
  }, []);
  // Where nobody could be asked there is nothing to press, as at a stone of the map.
  if (!can) return null;
  return (
    <Button
      type="button"
      variant="outline"
      size="sm"
      className={cn("shrink-0", className)}
      title={askAboutHint()}
      onClick={() => {
        onRefused(null);
        askAbout(subject, desktopConversation, onRefused, { isCurrent: () => stands.current });
      }}
    >
      {ASK_ABOUT}
    </Button>
  );
}
