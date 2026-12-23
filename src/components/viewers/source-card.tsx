/**
 * What a node stands for outside keeper, as an address (graph-modules E07, D-83): whole, to be read and
 * copied, and with what opens it where something does (`resolvers.ts`). Drawing it connects to nothing.
 *
 * It stands in the inspector and in the frame over the map (`source-open.tsx`), and has no way to the
 * browser of its own: whoever draws it gives that.
 */
import { Check, Copy, ExternalLink } from "lucide-react";
import { useState } from "react";
import { logFailure } from "@/lib/failure";
import { withoutAddress } from "@/lib/sources/address";
import { openingOf } from "@/lib/sources/resolvers";
import "./source-card.css";

const logCard = logFailure("sourceCard");

export interface SourceCardProps {
  /** Its locator's kind, as the graph has it: also one this keeper does not know. */
  kind: string | null;
  address: string;
  /** Hands an address to the person's browser. */
  open(address: string): Promise<unknown>;
}

export function SourceCard({ kind, address, open }: SourceCardProps) {
  const [copied, setCopied] = useState<string | null>(null);
  const [refusal, setRefusal] = useState<string | null>(null);
  const opening = openingOf(kind, address);
  const attempt = async (given: string, act: () => Promise<unknown>, refused: string) => {
    setRefusal(null);
    try {
      await act();
      return true;
    } catch (raw) {
      logCard(withoutAddress(raw, given));
      setRefusal(refused);
      return false;
    }
  };
  return (
    <div className="source-card">
      <p className="source-card-address">{address}</p>
      <div className="source-card-acts">
        {opening.how === "browser" && (
          <button
            type="button"
            className="source-card-act"
            onClick={() =>
              void attempt(
                opening.address,
                () => open(opening.address),
                "keeper could not open it in your browser.",
              )
            }
          >
            <ExternalLink className="size-3.5" aria-hidden />
            Open in your browser
          </button>
        )}
        <button
          type="button"
          className="source-card-act"
          onClick={async () => {
            const done = await attempt(
              address,
              () => navigator.clipboard.writeText(address),
              "keeper could not copy it. Select the address and copy it yourself.",
            );
            setCopied(done ? address : null);
          }}
        >
          {copied === address ? (
            <Check className="size-3.5" aria-hidden />
          ) : (
            <Copy className="size-3.5" aria-hidden />
          )}
          Copy
        </button>
        <span className="source-card-said" role="status">
          {copied === address ? "Copied" : ""}
        </span>
      </div>
      {opening.how === "copy" && (
        <p className="source-card-said">keeper opens nothing for this kind of address.</p>
      )}
      {refusal !== null && (
        <p className="source-card-said" role="alert">
          {refusal}
        </p>
      )}
    </div>
  );
}
