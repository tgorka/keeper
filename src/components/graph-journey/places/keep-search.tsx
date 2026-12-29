/**
 * At the head of the search stone (epic-journey-places, E06-REQ-30): keep the answer under a name,
 * then pin it or forget it. Every question is asked where it was pressed, and the focus goes on
 * where the press left off: nothing opens over the answer.
 *
 * It comes with the stone it stands on (`SEARCH_ANSWER` in `../pressed.ts`), its styles with the map: a
 * stylesheet that did not come once is not asked for again with the code.
 */
import { Bookmark, Check, X } from "lucide-react";
import {
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { logFailure } from "@/lib/failure";
import { syncErrorMessage } from "@/lib/stores/sync";
import type { SearchQuestion } from "../search-question";
import type { SavedSearch } from "./contract";
import { PinButton } from "./flags";
import { NAME_MOST, nameOf, searchId } from "./kept-search-stone";

/** What is pressed may take its time, may throw, and may answer with a sentence: why it was not done. */
export interface KeepSearchProps {
  /** The question of the answer that stands. */
  question: SearchQuestion;
  /** It, kept, or `null`. */
  kept: SavedSearch | null;
  /** It is pinned, with a flag or without. */
  pinned: boolean;
  onKeep(name: string): unknown;
  onForget(): unknown;
  /** Pin it, or unpin it. */
  onPin(): unknown;
}

/** Another question is another control: a name half written belongs to the one it was for. */
export function KeepSearch(props: KeepSearchProps) {
  return <Keeper key={searchId(props.question)} {...props} />;
}

const logPress = logFailure("river.keep-search");

function Keeper({ question, kept, pinned, onKeep, onForget, onPin }: KeepSearchProps) {
  const [asks, setAsks] = useState<"name" | "forget" | null>(null);
  // Kept here: what is kept shows at once, and a refusal brings the field back with what was written.
  const [name, setName] = useState("");
  const [said, setSaid] = useState<string | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const within = useRef(false);
  const busy = useRef(false);
  /** The person took back that they forget it: Forget is where they were. */
  const spared = useRef(false);

  // What a press takes away had the focus: it goes on to what stands there now.
  useLayoutEffect(() => {
    const { activeElement } = document;
    if (!within.current || (activeElement !== null && activeElement !== document.body)) return;
    const at = spared.current ? ".keep-search-quiet" : "input, button";
    spared.current = false;
    root.current?.querySelector<HTMLElement>(at)?.focus();
  });

  /** One at a time; whether it was done. A refusal is said here. */
  const press = async (act: () => unknown): Promise<boolean> => {
    if (busy.current) return false;
    busy.current = true;
    setSaid(null);
    try {
      const answer = await act();
      const refused = typeof answer === "string" && answer !== "";
      setSaid(refused ? answer : null);
      return !refused;
    } catch (raw) {
      logPress(raw);
      setSaid(syncErrorMessage(raw, "That did not work. Try again."));
      return false;
    } finally {
      busy.current = false;
    }
  };

  const stop = () => {
    spared.current = asks === "forget";
    setAsks(null);
    setSaid(null);
  };
  const forget = async () => {
    if (await press(onForget)) setAsks(null);
  };

  const suggested = nameOf(question);
  const keep = async () => {
    if (await press(() => onKeep(name.trim() || suggested))) setAsks(null);
  };

  let shown: ReactNode;
  if (kept === null) {
    shown =
      asks === "name" ? (
        <NameField
          name={name}
          suggested={suggested}
          onName={setName}
          onKeep={keep}
          onCancel={stop}
        />
      ) : (
        <button
          type="button"
          className="place-pin"
          aria-label="Keep this search"
          title="Keep this search"
          onClick={() => {
            setName(suggested);
            setAsks("name");
          }}
        >
          <Bookmark aria-hidden />
          <span>
            Keep<span className="keep-search-whole"> this search</span>
          </span>
        </button>
      );
  } else if (asks === "forget") {
    shown = <AskForget name={kept.name} onForget={forget} onCancel={stop} />;
  } else {
    shown = (
      <>
        <PinButton title={kept.name} pinned={pinned} onToggle={() => void press(onPin)} />
        <button
          type="button"
          className="keep-search-quiet"
          aria-label={`Forget ${kept.name}`}
          title={`Forget ${kept.name}`}
          onClick={() => {
            if (pinned) setAsks("forget");
            else void forget();
          }}
        >
          Forget
        </button>
      </>
    );
  }

  return (
    // biome-ignore lint/a11y/useSemanticElements: what can be done with the search, not a form's fieldset.
    <div
      ref={root}
      role="group"
      aria-label="Keep this search"
      className="keep-search"
      data-asks={asks ?? undefined}
      onFocus={() => {
        within.current = true;
      }}
      // A control taken from the page says no blur: only the person leaving does.
      onBlur={() => {
        within.current = false;
      }}
    >
      {shown}
      {said !== null && (
        <p className="keep-search-said" role="alert">
          {said}
        </p>
      )}
    </div>
  );
}

/** Escape answers this question only: the map's own ladder starts after it. */
const onEscape = (cancel: () => void) => (event: KeyboardEvent) => {
  if (event.key !== "Escape" || event.nativeEvent.isComposing) return;
  event.preventDefault();
  event.stopPropagation();
  cancel();
};

function NameField(props: {
  name: string;
  suggested: string;
  onName(name: string): void;
  onKeep(): void;
  onCancel(): void;
}) {
  const { name, suggested, onName, onKeep, onCancel } = props;
  const field = useRef<HTMLInputElement>(null);
  // The name is only a suggestion: the first key writes over it.
  useEffect(() => {
    field.current?.focus();
    field.current?.select();
  }, []);
  return (
    <form
      className="keep-search-name"
      onKeyDown={onEscape(onCancel)}
      onSubmit={(event: FormEvent) => {
        event.preventDefault();
        onKeep();
      }}
    >
      <Bookmark aria-hidden />
      <input
        ref={field}
        type="text"
        aria-label="Name of this search"
        placeholder={suggested}
        value={name}
        maxLength={NAME_MOST}
        autoComplete="off"
        onChange={(event) => onName(event.target.value)}
      />
      <button type="submit" aria-label="Keep it" title="Keep it (Enter)">
        <Check aria-hidden />
      </button>
      <button
        type="button"
        aria-label="Do not keep it"
        title="Do not keep it (Escape)"
        onClick={onCancel}
      >
        <X aria-hidden />
      </button>
    </form>
  );
}

function AskForget(props: { name: string; onForget(): void; onCancel(): void }) {
  const { name, onForget, onCancel } = props;
  const question = useId();
  const first = useRef<HTMLButtonElement>(null);
  // A Mac's webview gives a pressed button no focus: Escape would not be heard here.
  useEffect(() => first.current?.focus(), []);
  return (
    // biome-ignore lint/a11y/useSemanticElements: a question's answers, not a form's fieldset.
    <div
      role="group"
      aria-labelledby={question}
      className="keep-search-forget"
      onKeyDown={onEscape(onCancel)}
    >
      <p id={question}>Forget it and its pin?</p>
      <button
        ref={first}
        type="button"
        className="place-pin"
        aria-label={`Forget ${name}`}
        onClick={onForget}
      >
        Forget
      </button>
      {/* Where Forget was: a press too many keeps the search. */}
      <button type="button" className="keep-search-quiet" onClick={onCancel}>
        Cancel
      </button>
    </div>
  );
}
