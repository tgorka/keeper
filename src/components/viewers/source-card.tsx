/**
 * What a node stands for outside keeper, as an address (graph-modules E07, D-83, D-89): whole, to be read
 * and copied, and with what opens it where something does (`resolvers.ts`). Drawing it connects to nothing.
 *
 * It stands in the inspector and in the frame over the map (`source-open.tsx`), and has no way out of its
 * own: whoever draws it gives that. A web page goes to the browser at once. Anything else goes through
 * keeper's Rust, which answers what to ask first (`source-question.tsx`).
 */
import { Check, Copy, ExternalLink, FolderOpen } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { SourceAgreedVm } from "@/lib/ipc/gen/SourceAgreedVm";
import type { SourceOpenedVm } from "@/lib/ipc/gen/SourceOpenedVm";
import { withoutAddress } from "@/lib/sources/address";
import type { SourceAt, SourcesPort } from "@/lib/sources/port";
import { openingOf, throughRust } from "@/lib/sources/resolvers";
import { SourceQuestion } from "./source-question";
import "./source-card.css";

const logCard = logFailure("sourceCard");

export interface SourceCardProps {
  /** Its locator's kind, as the graph has it: also one this keeper does not know. */
  kind: string | null;
  address: string;
  /** The folded Inspector already shows the address and its Copy button. */
  addressShown?: boolean;
  /** Hands an address to the person's browser. */
  open(address: string): Promise<unknown>;
  /** The node. Whoever draws another one, or another address of it, gives the card another `key`. */
  at: SourceAt;
  /** keeper's own way out for what is no web page; none on keeper's page in a browser. */
  sources?: SourcesPort;
  /** The source wants a sign-in of its own (`needs_sign_in`). */
  needsSignIn?: boolean;
  /** A press on the node brought the card, and it goes on with that at once. */
  pressed?: boolean;
}

/** What came of it, in a sentence; `null` while the person is asked. */
function said(answer: SourceOpenedVm): string | null {
  switch (answer.state) {
    case "asks":
      return null;
    case "opened":
      return answer.scheme === "file"
        ? "Shown in your file manager."
        : `Handed to the program for ${answer.scheme} addresses.`;
    case "notHere":
      return "This path is not on this computer.";
    case "noProgram":
      return `This computer has no program for ${answer.scheme} addresses. Copy the address to use it elsewhere.`;
    case "nothing":
      return "keeper opens nothing for this kind of address.";
  }
}

export function SourceCard({
  kind,
  address,
  addressShown = false,
  open,
  at,
  sources,
  needsSignIn = false,
  pressed = false,
}: SourceCardProps) {
  const [copied, setCopied] = useState<string | null>(null);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [answer, setAnswer] = useState<SourceOpenedVm | null>(null);
  const [busy, setBusy] = useState(false);
  const opener = useRef<HTMLButtonElement>(null);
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

  /** The next step of an address that is no web page. */
  const goOn = async (agreed: SourceAgreedVm | null) => {
    if (sources === undefined || busy) return;
    setBusy(true);
    setAnswer(null);
    await attempt(
      address,
      async () => setAnswer(await sources.open(at, agreed)),
      "keeper could not open it.",
    );
    setBusy(false);
  };
  const first = useRef(pressed && throughRust(opening));
  const next = useRef(goOn);
  next.current = goOn;
  useEffect(() => {
    if (!first.current) return;
    first.current = false;
    void next.current(null);
  }, []);

  const question = answer?.state === "asks" ? answer.question : null;
  const sentence = answer === null ? null : said(answer);
  // The question takes the focus, and gives it back to what asked.
  const asked = useRef(false);
  useEffect(() => {
    if (question === null && asked.current) opener.current?.focus();
    asked.current = question !== null;
  }, [question]);
  return (
    <div className="source-card">
      {(!addressShown || question !== null) && (
        <p className="source-card-address">{question?.address ?? address}</p>
      )}
      {needsSignIn && (
        <p className="source-card-said">
          This source needs a sign-in of its own. keeper has none for it.
        </p>
      )}
      {question !== null ? (
        <SourceQuestion
          question={question}
          onYes={(always) => void goOn({ address: question.address, always })}
          onNo={() => setAnswer(null)}
        />
      ) : (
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
          {throughRust(opening) && sources !== undefined && (
            <button
              ref={opener}
              type="button"
              className="source-card-act"
              aria-disabled={busy}
              onClick={() => void goOn(null)}
            >
              {opening.how === "folder" ? (
                <FolderOpen className="size-3.5" aria-hidden />
              ) : (
                <ExternalLink className="size-3.5" aria-hidden />
              )}
              {opening.how === "folder" ? "Show in your file manager" : "Open"}
            </button>
          )}
          {!addressShown && (
            <>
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
            </>
          )}
        </div>
      )}
      {opening.how === "copy" && (
        <p className="source-card-said">keeper opens nothing for this kind of address.</p>
      )}
      {throughRust(opening) && sources === undefined && (
        <p className="source-card-said">keeper opens this from its own window, not from here.</p>
      )}
      {throughRust(opening) && (
        <p className="source-card-said" role="status">
          {sentence}
        </p>
      )}
      {answer?.state === "opened" && answer.always && (
        <Always key={answer.scheme} scheme={answer.scheme} sources={sources} />
      )}
      {refusal !== null && (
        <p className="source-card-said" role="alert">
          {refusal}
        </p>
      )}
    </div>
  );
}

/** What goes without a question on this computer, and the way back to being asked. */
function Always({ scheme, sources }: { scheme: string; sources?: SourcesPort }) {
  const [state, setState] = useState<"allowed" | "asks" | "failed">("allowed");
  if (state === "asks") return <p className="source-card-said">keeper will ask again.</p>;
  const does = scheme === "file" ? "shows paths" : `opens ${scheme} addresses`;
  return (
    <div className="source-card-acts">
      <p className="source-card-said">
        {state === "failed"
          ? "keeper could not change that."
          : `On this computer keeper ${does} you wrote without asking.`}
      </p>
      <button
        type="button"
        className="source-card-act"
        onClick={() =>
          void sources?.askAgain(scheme).then(
            () => setState("asks"),
            (raw: unknown) => {
              logCard(raw);
              setState("failed");
            },
          )
        }
      >
        Ask me again
      </button>
    </div>
  );
}
