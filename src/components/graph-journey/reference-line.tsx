/**
 * Where a node leads (D-109): the drive and the path in it, keeper's own reading, or an address, with a way
 * to copy it. It comes with the preview or the Inspector, and the map itself imports nothing from here
 * (`check:journey-chunks`); the icons and the words are `reference.tsx`'s.
 */
import { Check, Copy } from "lucide-react";
import { useState } from "react";
import type { GraphViewNodeOutput } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { withoutAddress } from "@/lib/sources/address";
import { ReferenceMark, referenceOf } from "./reference";

const logReference = logFailure("journey.reference");

/** Where `model`'s node leads, as it is shown and copied; `null` where that is not known here. */
function destinationOf(model: GraphViewNodeOutput, is: string): string | null {
  const { domain, node, locator } = model;
  if (node.source !== undefined) return locator?.locator ?? null;
  if (is === "live") return `keeper's reading of ${node.module} on this device`;
  // A setting may be of the graph alone too: then it names no entry of the drive.
  if (is === "graph" || (is === "setting" && locator == null)) return domain;
  const path = locator?.path;
  if (path === undefined) return null;
  return path === "" ? domain : `${domain}/${path}`;
}

/** Let the summary trim the middle with CSS. Selection, speech and Copy keep the entire address. */
function Destination({ value }: { value: string }) {
  const chars = Array.from(value);
  const middle = Math.ceil(chars.length / 2);
  return (
    <span className="journey-reference-place" title={value}>
      <span>{chars.slice(0, middle).join("")}</span>
      <span>{chars.slice(middle).join("")}</span>
    </span>
  );
}

/**
 * What the inspected node stands for, where that leads, and a way to copy it. It opens nothing, and
 * needs only the model of `graph.view_node`.
 */
export function ReferenceLine({
  model,
  preview,
}: {
  model: GraphViewNodeOutput;
  /** The kind in the preview, with the destination on hover. Copy stays in the Inspector. */
  preview?: string;
}) {
  const [tried, setTried] = useState<{ node: string; what: string; copied: boolean } | null>(null);
  const reference = referenceOf(model.node);
  if (reference === null) return null;
  const { Icon, is, words } = reference;
  const destination = destinationOf(model, is);
  if (preview !== undefined) {
    return (
      <>
        <ReferenceMark sole node={model.node} />
        <span title={destination ?? words}>{preview}</span>
      </>
    );
  }
  // Another node, or another place of this one, has not been copied yet.
  const now = tried?.node === model.node.id && tried.what === destination ? tried : null;
  const configures = is === "setting" ? (model.configures ?? []) : [];
  const configured = `Configures ${configures.map(({ title }) => title).join(", ")}`;
  const copy = async (what: string) => {
    let copied = true;
    try {
      await navigator.clipboard.writeText(what);
    } catch (raw) {
      logReference(withoutAddress(raw, what));
      copied = false;
    }
    setTried({ node: model.node.id, what, copied });
  };
  return (
    <div className="journey-reference-line" data-reference={is}>
      <span className="journey-reference-words">
        <Icon aria-hidden />
        {words}
      </span>
      {destination === null ? (
        <span>
          {model.node.source === undefined
            ? "Its place in the drive is not known here"
            : "Its address is not known here"}
        </span>
      ) : (
        <>
          <Destination value={destination} />
          <button
            type="button"
            className="journey-water-btn"
            aria-label="Copy where it leads"
            onClick={() => void copy(destination)}
          >
            {now?.copied ? <Check aria-hidden /> : <Copy aria-hidden />}
            Copy
          </button>
          <span role="status">{now?.copied ? "Copied" : ""}</span>
        </>
      )}
      {configures.length > 0 && (
        <span className="journey-reference-configures" title={configured}>
          {configured}
        </span>
      )}
      {now?.copied === false && (
        <span role="alert">keeper could not copy it. Select it and copy it yourself.</span>
      )}
    </div>
  );
}
