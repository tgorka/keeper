/**
 * What the person is asked before an address of the map leaves keeper for another program (graph-modules
 * E07 S2 and S5, D-89, D-93): its scheme, the program that will open it where the system tells, and who wrote
 * it, under the whole address, which the card shows. The question
 * comes from Rust (`keeper_core::platform::open_source`), and nothing is opened before its answer went back there.
 */
import { useEffect, useId, useRef, useState } from "react";
import type { SourceQuestionVm } from "@/lib/ipc/gen/SourceQuestionVm";
import type { SourceWriter } from "@/lib/ipc/gen/SourceWriter";

const WROTE: Record<SourceWriter, string> = {
  me: "You",
  person: "Somebody else",
  agent: "An agent",
  tool: "A program",
};

export interface SourceQuestionProps {
  question: SourceQuestionVm;
  onYes(always: boolean): void;
  onNo(): void;
}

export function SourceQuestion({ question, onYes, onNo }: SourceQuestionProps) {
  const { scheme, program, writtenBy, mayAlways } = question;
  const [always, setAlways] = useState(false);
  const asked = useId();
  const group = useRef<HTMLFieldSetElement>(null);
  useEffect(() => group.current?.focus(), []);
  const path = scheme === "file";
  return (
    <fieldset
      ref={group}
      className="source-question"
      aria-labelledby={asked}
      tabIndex={-1}
      onKeyDown={(event) => {
        if (event.key !== "Escape" || event.defaultPrevented) return;
        event.preventDefault();
        event.stopPropagation();
        onNo();
      }}
    >
      <p id={asked} className="source-question-asked">
        {path
          ? "Show this in your file manager?"
          : program === null
            ? `Hand this address to the program this computer has for ${scheme}?`
            : `Open this address in ${program}?`}
      </p>
      <dl className="source-question-facts">
        <dt>Scheme</dt>
        <dd>{path ? "file, a path of this computer" : scheme}</dd>
        {program !== null && (
          <>
            <dt>Opens in</dt>
            <dd>{program}</dd>
          </>
        )}
        <dt>Written by</dt>
        <dd>{writtenBy === null ? "keeper does not know" : WROTE[writtenBy]}</dd>
      </dl>
      {mayAlways && (
        <label className="source-question-always">
          <input
            type="checkbox"
            checked={always}
            onChange={(event) => setAlways(event.target.checked)}
          />
          Always on this computer
        </label>
      )}
      <div className="source-card-acts">
        <button type="button" className="source-card-act" onClick={() => onYes(always)}>
          {path ? "Show it" : "Open it"}
        </button>
        <button type="button" className="source-card-act" onClick={onNo}>
          Cancel
        </button>
      </div>
    </fieldset>
  );
}
