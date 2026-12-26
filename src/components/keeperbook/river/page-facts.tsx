/**
 * What the Inspector says of a page beside what the graph knows (story 3.4): its paper and how many pictures it holds, read
 * from the copy on this device. Who was on it last is not among them: only the server's list of versions tells that, or
 * the page itself once it is open.
 */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { type PageFacts as Facts, factsOf, type NodeAt } from "@/lib/keeperbook/river/page-of-node";
import type { Shelf } from "@/lib/keeperbook/shelf";
import { idle } from "@/lib/keeperbook/thumbnail/pace";
import { NOT_HERE, NOT_READ } from "./page-preview";
import "./river-parts.css";
import { usePageHere } from "./use-page-here";
import { windowShelf } from "./window-shelf";

export function PageFacts({
  at,
  shelf = windowShelf(),
}: {
  readonly at: NodeAt;
  readonly shelf?: Shelf;
}) {
  const here = usePageHere(shelf, at);
  const [facts, setFacts] = useState<Facts | null>(null);
  const text = here.kind === "here" ? here.page.text : null;
  useEffect(() => {
    if (text === null) {
      setFacts(null);
      return;
    }
    let gone = false;
    // A dense page takes a moment to read whole: not while somebody moves on the map.
    idle()
      .then(() => {
        if (!gone) setFacts(factsOf(text));
      })
      .catch(logFailure("keeperbook.riverFacts"));
    return () => {
      gone = true;
    };
  }, [text]);
  const none = here.kind === "missing" ? NOT_HERE : here.kind === "failed" ? NOT_READ : null;
  return (
    <>
      <Fact name="paper" label="Paper" value={facts?.paper ?? null} none={none} />
      <Fact
        name="pictures"
        label="Pictures"
        value={facts === null ? null : facts.pictures === 0 ? "None" : String(facts.pictures)}
        none={none}
      />
    </>
  );
}

function Fact({
  name,
  label,
  value,
  none,
}: {
  readonly name: string;
  readonly label: string;
  readonly value: string | null;
  readonly none: string | null;
}) {
  return (
    <div className="journey-water-fact" data-fact={name}>
      <span className="journey-water-label">{label}</span>
      <span className="journey-water-fact-val">
        {value ?? <span className="journey-water-quiet">{none ?? "Reading…"}</span>}
      </span>
    </div>
  );
}
