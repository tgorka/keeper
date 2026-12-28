/**
 * What the two acts on topics ask, and what became of them (D-71): a new topic's name, sentence, tag
 * and priority; the topic a page goes to, and which one it leaves when it is in several. Once it is
 * done the dialog is gone, and a line above the map says it, with the one press that takes it back.
 *
 * A stone of several drives asks which one, as everything the map writes does (D-47); one where the
 * act cannot be done is listed with the reason. What an edit may be is Rust's to say.
 */
import { Loader2, Tag, Tags, X } from "lucide-react";
import {
  type Dispatch,
  type FormEvent,
  type ReactNode,
  type SetStateAction,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { GivenUp, useKeptField } from "@/hooks/use-kept-field";
import type { CoreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { driveKey } from "./atlas";
import { sentenceOf } from "./core-sentence";
import { DriveMark } from "./drive-marks";
import { normaliseTag } from "./find-rules";
import {
  ADVISED,
  makeTopic,
  movePage,
  nextNumber,
  type Offer,
  type Topic,
  type TopicAsk,
  type TopicDone,
  type TopicState,
  takeBack,
  topicsOf,
} from "./topics";
import "./topic-dialog.css";

const logTopics = logFailure("journey.topics");
/** What refused an act: Rust's own words, thrown by `topics.ts`, or why it could not be asked. */
const whyNot = (raw: unknown, fallback: string) =>
  raw instanceof Error && raw.message !== "" ? raw.message : sentenceOf(raw, fallback);

export interface TopicDialogProps {
  state: TopicState;
  client: CoreClient;
  /** What is on the screen next; `null` is nothing more. */
  onState: Dispatch<SetStateAction<TopicState | null>>;
  /** The graph is another one: the map is to be read again. */
  onChanged(): void;
  /** Said where the line it was asked from is gone. */
  onRefused(sentence: string): void;
}

export function TopicDialog({ state, ...rest }: TopicDialogProps) {
  if (state.act !== "done") return <Asked ask={state} {...rest} />;
  // Another act has a line of its own: it takes the focus, and nothing of the last one stands in it.
  return <Done key={`${state.title} ${JSON.stringify(state.undo)}`} done={state} {...rest} />;
}

// ── The question ─────────────────────────────────────────────────────────────────────────────

/** What both forms are given. */
interface FormProps {
  client: CoreClient;
  offer: Offer;
  /** The topics of the offer's drive; `null` until they were read. */
  topics: readonly Topic[] | null;
  /** The dialog around the form's own fields. */
  frame: Omit<FrameProps, "submit" | "ready" | "onSubmit" | "children">;
  run(act: () => Promise<TopicDone>): void;
}

function Asked({
  ask,
  client,
  onState,
  onChanged,
}: Omit<TopicDialogProps, "state"> & { ask: TopicAsk }) {
  const { act, offers, from } = ask;
  const [at, setAt] = useState(() =>
    Math.max(
      offers.findIndex(({ why }) => why === null),
      0,
    ),
  );
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [read, setRead] = useState<{ offer: Offer; topics: Topic[] } | null>(null);
  const offer = offers[at];
  const done = useRef(false);
  const isGivenUp = useRef(false);
  const close = useCallback(() => {
    isGivenUp.current = true;
    onState(null);
  }, [onState]);

  useEffect(() => {
    let here = true;
    topicsOf(client, offer.drive).then(
      (topics) => {
        if (here) setRead({ offer, topics });
      },
      (raw: unknown) => {
        logTopics(raw);
        if (here) setError("keeper could not read this drive's topics.");
      },
    );
    return () => {
      here = false;
    };
  }, [client, offer]);

  // The focus goes back to what the menu was opened on, unless something was done: then the line has it.
  useEffect(
    () => () => {
      if (!done.current && from instanceof HTMLElement && from.isConnected) {
        requestAnimationFrame(() => from.focus());
      }
    },
    [from],
  );
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      if (!busy) close();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [busy, close]);

  const run: FormProps["run"] = (make) => {
    if (busy) return;
    setBusy(true);
    setError(null);
    make().then(
      (made) => {
        done.current = true;
        onState(made);
        onChanged();
      },
      (raw: unknown) => {
        logTopics(raw);
        setBusy(false);
        setError(whyNot(raw, "keeper could not do this."));
      },
    );
  };
  const frame = {
    ask,
    at,
    onDrive: (index: number) => {
      setAt(index);
      setError(null);
    },
    busy,
    error,
    onClose: close,
  };
  const topics = read?.offer === offer ? read.topics : null;
  const Form = act === "new" ? NewTopic : MovePage;
  return (
    <GivenUp value={isGivenUp}>
      <Form client={client} offer={offer} topics={topics} frame={frame} run={run} />
    </GivenUp>
  );
}

interface FrameProps {
  ask: TopicAsk;
  /** Which of the offers is chosen. */
  at: number;
  onDrive(index: number): void;
  busy: boolean;
  error: string | null;
  onClose(): void;
  submit: string;
  ready: boolean;
  onSubmit(): void;
  children: ReactNode;
}

function Frame({
  ask: { act, node, offers },
  at,
  onDrive,
  busy,
  error,
  onClose,
  submit,
  ready,
  onSubmit,
  children,
}: FrameProps) {
  const id = useId();
  const Icon = act === "new" ? Tags : Tag;
  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        className="journey-action-dialog journey-topic-dialog"
        data-testid="journey-topic-dialog"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <header className="journey-action-head">
          <h2 id={`${id}-title`} className="journey-action-title">
            <Icon className="size-4 shrink-0" aria-hidden />
            <span>
              {act === "new"
                ? `New topic in ${node.title}`
                : `Move “${node.title}” to another topic`}
            </span>
          </h2>
          <button
            type="button"
            className="journey-action-close"
            aria-label="Cancel"
            disabled={busy}
            onClick={onClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <form
          className="journey-action-form"
          onSubmit={(event: FormEvent) => {
            event.preventDefault();
            if (ready && !busy) onSubmit();
          }}
        >
          {offers.length > 1 && (
            <fieldset className="journey-topic-choice" disabled={busy}>
              <legend className="journey-action-label">Drive</legend>
              {offers.map(({ drive, why }, index) => (
                <label key={driveKey(drive)}>
                  <input
                    type="radio"
                    name={`${id}-drive`}
                    checked={index === at}
                    disabled={why !== null}
                    onChange={() => onDrive(index)}
                  />
                  <DriveMark drive={drive} />
                  <span>
                    {drive.domain}
                    {why !== null && <span className="journey-topic-small">{why}</span>}
                  </span>
                </label>
              ))}
            </fieldset>
          )}
          {children}
          {error !== null && (
            <p className="journey-action-error" role="alert">
              {error}
            </p>
          )}
          <footer className="journey-action-foot">
            <button type="button" className="journey-action-btn" disabled={busy} onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              className="journey-action-btn journey-action-btn-primary"
              disabled={busy || !ready}
            >
              {busy && <Loader2 className="size-3.5 journey-spin" aria-hidden />}
              {submit}
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}

function NewTopic({ client, offer, topics, frame, run }: FormProps) {
  const id = useId();
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  /** What was typed there; `null` while it follows the name, or the topics beside it. */
  const [ownTag, setOwnTag] = useState<string | null>(null);
  const [ownNumber, setOwnNumber] = useState<string | null>(null);
  const { node } = frame.ask;
  const kept = ["new topic", driveKey(offer.drive), offer.id];
  const keptTitle = useKeptField(
    {
      of: JSON.stringify([...kept, "name"]),
      goesAlong: true,
      name: `New topic in ${node.title}: its name`,
      text: title,
    },
    setTitle,
  );
  const keptDescription = useKeptField(
    {
      of: JSON.stringify([...kept, "sentence"]),
      goesAlong: true,
      name: `New topic in ${node.title}: what it is about`,
      text: description,
    },
    setDescription,
  );
  const above = offer.node.tag ?? null;
  const first = useRef<HTMLInputElement>(null);
  useEffect(() => first.current?.focus(), []);

  // One level of a tag holds no slash, whatever the name has.
  const level = normaliseTag(title.replace(/\//g, " "));
  const tag = ownTag ?? (level === null ? "" : above === null ? level : `${above}/${level}`);
  const beside = (topics ?? []).filter((one) =>
    above === null ? !one.tag.includes("/") : one.tag.startsWith(`${above}/`),
  );
  const next = nextNumber(beside);
  const number = (ownNumber ?? (next === null ? "" : String(next).padStart(2, "0"))).trim();
  const numbered = number === "" || /^\d{1,2}$/.test(number);
  return (
    <Frame
      {...frame}
      submit="Make topic"
      ready={title.trim() !== "" && tag.trim() !== "" && numbered}
      onSubmit={() =>
        run(async () => {
          const made = await makeTopic(client, offer, {
            title,
            description,
            tag,
            priority: number === "" ? null : Number(number),
          });
          keptTitle.settle();
          keptDescription.settle();
          return made;
        })
      }
    >
      <div className="journey-action-body">
        <label htmlFor={`${id}-name`} className="journey-action-label">
          Name
        </label>
        <input
          {...keptTitle.field}
          ref={first}
          id={`${id}-name`}
          type="text"
          className="journey-action-input"
          value={title}
          disabled={frame.busy}
          onChange={(event) => setTitle(event.target.value)}
        />
      </div>
      <div className="journey-action-body">
        <label htmlFor={`${id}-sentence`} className="journey-action-label">
          In one sentence, what it is about
        </label>
        <input
          {...keptDescription.field}
          id={`${id}-sentence`}
          type="text"
          className="journey-action-input"
          maxLength={300}
          value={description}
          disabled={frame.busy}
          onChange={(event) => setDescription(event.target.value)}
        />
      </div>
      <div className="journey-topic-pair">
        <div className="journey-action-body">
          <label htmlFor={`${id}-tag`} className="journey-action-label">
            Tag
          </label>
          <input
            id={`${id}-tag`}
            type="text"
            className="journey-action-input"
            spellCheck={false}
            value={tag}
            disabled={frame.busy}
            // Emptied, it follows the name again.
            onChange={(event) => setOwnTag(event.target.value === "" ? null : event.target.value)}
          />
        </div>
        <div className="journey-action-body">
          <label htmlFor={`${id}-number`} className="journey-action-label">
            Priority
          </label>
          <input
            id={`${id}-number`}
            type="text"
            inputMode="numeric"
            className="journey-action-input"
            placeholder="none"
            value={number}
            aria-describedby={`${id}-order`}
            aria-invalid={!numbered}
            disabled={frame.busy}
            onChange={(event) => setOwnNumber(event.target.value)}
          />
        </div>
      </div>
      <p id={`${id}-order`} className="journey-action-hint">
        A priority is 00 to 99, lower first. A topic without one stands after those that have one.
      </p>
      {above === null && beside.length >= ADVISED && (
        <p className="journey-action-hint" role="note">
          {offer.drive.domain} has {beside.length} topics already. Ten are about as many as one
          finds one's way in: this may do better inside one of them.
        </p>
      )}
    </Frame>
  );
}

function MovePage({ client, offer, topics, frame, run }: FormProps) {
  const id = useId();
  const { leaves, tags, node } = offer;
  const [picked, setPicked] = useState<{ offer: Offer; from?: string; to?: string }>({ offer });
  const chosen = picked.offer === offer ? picked : { offer };
  const leaving = leaves.find(({ tag }) => tag === chosen.from) ?? leaves[0];
  const to = topics?.find(({ tag }) => tag === chosen.to);
  /** A topic the page has already stays in the list, off: what is in it stands under it. */
  const has = (tag: string) => tags.includes(tag);
  const list = useRef<HTMLDivElement>(null);
  // Once, when there is something to choose: another drive is picked where the focus is.
  const entered = useRef(false);
  const here = topics !== null;
  useEffect(() => {
    if (!here || entered.current) return;
    entered.current = true;
    list.current?.querySelector<HTMLElement>("input:enabled")?.focus();
  }, [here]);
  return (
    <Frame
      {...frame}
      submit="Move"
      ready={leaving !== undefined && to !== undefined}
      onSubmit={() => {
        if (leaving !== undefined && to !== undefined)
          run(() => movePage(client, offer, leaving, to));
      }}
    >
      {leaves.length > 1 && (
        <fieldset className="journey-topic-choice" disabled={frame.busy}>
          <legend className="journey-action-label">It leaves</legend>
          {leaves.map(({ tag, topic }) => (
            <label key={tag}>
              <input
                type="radio"
                name={`${id}-from`}
                checked={tag === leaving?.tag}
                onChange={() => setPicked({ ...chosen, from: tag })}
              />
              <TopicName title={topic.title} tag={tag} />
            </label>
          ))}
        </fieldset>
      )}
      <div ref={list} className="journey-action-body">
        {topics === null ? (
          frame.error === null && (
            <p className="journey-action-hint">
              <Loader2 className="size-3.5 journey-spin" aria-hidden />
              Reading the topics…
            </p>
          )
        ) : topics.every(({ tag }) => has(tag)) ? (
          <p className="journey-action-hint">
            There is no other topic in this drive yet. The menu of its wiki makes one, which can be
            chosen here once it was sent.
          </p>
        ) : (
          <fieldset className="journey-topic-choice" disabled={frame.busy} data-long>
            <legend className="journey-action-label">
              {leaves.length > 1 ? "It goes to" : `From ${leaving?.topic.title} it goes to`}
            </legend>
            {topics.map(({ tag, title }) => (
              <label key={tag} data-level={tag.includes("/") ? 2 : 1}>
                <input
                  type="radio"
                  name={`${id}-to`}
                  checked={tag === chosen.to}
                  disabled={has(tag)}
                  onChange={() => setPicked({ ...chosen, to: tag })}
                />
                <TopicName title={has(tag) ? `${title}, where it is` : title} tag={tag} />
              </label>
            ))}
          </fieldset>
        )}
      </div>
      <p className="journey-action-hint">
        Only its tag changes. {node.kind === "Collection" ? "The folder" : "The file"} stays where
        it is.
      </p>
    </Frame>
  );
}

const TopicName = ({ title, tag }: { title: string; tag: string }) => (
  <span className="journey-topic-name">
    <span>{title}</span>
    <span className="journey-topic-tag">{tag}</span>
  </span>
);

// ── What became of it ────────────────────────────────────────────────────────────────────────

function Done({
  done,
  client,
  onState,
  onChanged,
  onRefused,
}: Omit<TopicDialogProps, "state"> & { done: TopicDone }) {
  const { title, lines, undo } = done;
  const line = useRef<HTMLDivElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The row it was asked on may be gone with its topic: the focus waits here, before Undo.
  useEffect(() => line.current?.focus(), []);
  const goBack = (undo: NonNullable<TopicDone["undo"]>) => {
    setBusy(true);
    setError(null);
    takeBack(client, undo).then(
      (back) => {
        // Something else may have been asked since, or this line dismissed.
        onState((now) => (now === done ? back : now));
        onChanged();
      },
      (raw: unknown) => {
        logTopics(raw);
        const why = whyNot(raw, "keeper could not take it back.");
        if (line.current === null) onRefused(why);
        setBusy(false);
        setError(why);
      },
    );
  };
  return (
    <div
      ref={line}
      role="status"
      tabIndex={-1}
      className="journey-topic-done"
      data-testid="journey-topic-done"
    >
      <div>
        <strong>{title}</strong>
        <p>{lines.join(" ")}</p>
        {error !== null && (
          <p className="journey-topic-refused" role="alert">
            {error}
          </p>
        )}
      </div>
      {undo !== null && (
        <button
          type="button"
          className="journey-error-retry"
          disabled={busy}
          onClick={() => goBack(undo)}
        >
          Undo
        </button>
      )}
      <button type="button" className="journey-error-retry" onClick={() => onState(null)}>
        Dismiss
      </button>
    </div>
  );
}
