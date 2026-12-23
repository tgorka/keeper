/**
 * The atlas card's behaviour (companion E04 S3): it says hello to its host, draws `show_atlas`'s
 * answer once, gives the host the links the person picks and asks keeper to open one. It holds no
 * act but those two and decides nothing (E04-REQ-06).
 */
import { LIMITS, OPEN_IN_ATLAS, PROTOCOL_VERSION, pickedContext, readCard } from "./contract";
import { connect, isFields, UNANSWERED } from "./host";
import { applyTheme } from "./theme";
import {
  type Drawn,
  drawCard,
  drawPlaces,
  drawSentence,
  NO_CARD,
  pickedText,
  type Row,
} from "./view";

export const OPENED = "Opened in keeper.";
export const NOT_OPENED = "keeper could not open this stone.";
/** The host ran no open, for the agent's session is over (E04-REQ-07). */
export const SESSION_OVER =
  "This conversation cannot reach keeper now. Send a message in it, then open the stone again.";
/**
 * The host answered an error and not what of. With T3 0.1.17 and Claude Code it is any tool error of
 * keeper's, its sentence lost on the way; with a host of other words it may be the session.
 */
export const NO_ANSWER =
  "keeper did not open this stone. Try again in a moment, or after a message in this conversation.";
/** Nothing came back in {@link OPEN_SECONDS}: it may still be on its way. */
export const UNANSWERED_OPEN =
  "There is no answer yet. This stone may still open; if it does not, try again.";
/** Nothing came back in {@link PICK_SECONDS}: the host may hold the picks and not have said so. */
export const UNANSWERED_PICK =
  "The conversation did not answer, so the agent may not get this. Try again.";

/** Longer than keeper's own door waits (10 s), whose sentence says more than silence. */
const OPEN_SECONDS = 20;
/** A host only writes a pick down. */
const PICK_SECONDS = 10;

/** How T3 0.1.17 says that the agent's session is over. */
const OVER = /\bthread is not running\b/;
export const NOT_TAKEN =
  "The conversation did not take this, so your picks are as before. Try again.";

/** The longest sentence of keeper's the card shows. */
const SENTENCE_CHARS = 200;
/** The longest name of a stone before a sentence about it. */
const NAME_CHARS = 40;

/**
 * keeper's own sentence in a tool error, `CODE: sentence`, or the page's when it has none for a
 * person: a stone that is not there is `NOT_FOUND` in words for a program.
 */
function refusal(result: Record<string, unknown>): string {
  const [first] = Array.isArray(result.content) ? result.content : [];
  const text = isFields(first) && typeof first.text === "string" ? first.text : "";
  const [, code, sentence = ""] = /^(?:([A-Z_]+): )?(.*)$/s.exec(text.trim()) ?? [];
  const none = code === "NOT_FOUND" || sentence === "";
  return none || sentence.length > SENTENCE_CHARS || /\p{Cc}/u.test(sentence)
    ? NOT_OPENED
    : sentence;
}

const why = (refused: unknown) => (refused instanceof Error ? refused.message : "");

/** How many stones an answer to `args` has: one for each different link. */
function placesFor(args: unknown): number {
  const links = isFields(args) && Array.isArray(args.links) ? args.links : [];
  return Math.min(Math.max(new Set(links).size, 1), LIMITS.links);
}

export function startCard(view: Window): void {
  const { document } = view;
  const root = document.documentElement;
  const main = document.getElementById("card");
  const said = document.getElementById("said");
  if (main === null || said === null) return;

  let context: Record<string, unknown> = {};
  let drawn: Drawn | null = null;
  /** The call has its end, a card or a refusal: a dated record that nothing replaces. */
  let ended = false;

  const setContext = (changes: unknown) => {
    if (isFields(changes)) context = { ...context, ...changes };
    applyTheme(root, context);
  };

  /** Tells a screen reader; a new node, so that the same sentence is said again. */
  const say = (sentence: string) => said.replaceChildren(document.createTextNode(sentence));
  /**
   * What the last act came to, in the card's one line for it: it stands at the stone it is about and
   * names it. With a line for each stone, twelve late refusals would be taller than a host's frame.
   */
  const line = document.createElement("p");
  const note = (row: Row, sentence: string, wrong = false, others = 0) => {
    const name = [...row.name];
    const about = name.length > NAME_CHARS ? `${name.slice(0, NAME_CHARS).join("")}…` : row.name;
    const subject = document.createElement("bdi");
    subject.textContent = about;
    line.className = wrong ? "note wrong" : "note";
    line.replaceChildren(subject, `${others > 0 ? ` and ${others} more` : ""}: ${sentence}`);
    row.facts.append(line);
    say(line.textContent ?? "");
  };

  // What the host holds, and what the person wants it to hold. One update runs at a time, so the
  // last one the host takes is the last one the person made.
  let given: string[] = [];
  let wanted: string[] = [];
  let giving = false;
  const same = (a: string[], b: string[]) => a.join() === b.join();

  /** A mark is only for what the host took; a pick on its way is busy (E04-REQ-04, "Said"). */
  const showPicks = () => {
    if (drawn === null) return;
    for (const { link, pick } of drawn.rows) {
      const has = given.includes(link);
      pick.setAttribute("aria-pressed", String(has));
      pick.setAttribute("aria-busy", String(has !== wanted.includes(link)));
    }
    drawn.picked.textContent = pickedText(given.length);
  };

  const pick = async (row: Row) => {
    line.remove();
    wanted = wanted.includes(row.link)
      ? wanted.filter((link) => link !== row.link)
      : [...wanted, row.link];
    showPicks();
    if (giving) return;
    giving = true;
    while (!same(wanted, given)) {
      const next = wanted;
      try {
        const params = pickedContext(next);
        await host.request({ method: "ui/update-model-context", params }, PICK_SECONDS);
        given = next;
        if (same(wanted, given)) say(pickedText(given.length));
      } catch (refused) {
        // Every change still on its way is lost with this one, whichever click began it.
        const [first, ...others] = (drawn?.rows ?? []).filter(
          ({ link }) => wanted.includes(link) !== given.includes(link),
        );
        wanted = given;
        const said = why(refused) === UNANSWERED ? UNANSWERED_PICK : NOT_TAKEN;
        if (first !== undefined) note(first, said, true, others.length);
      }
      showPicks();
    }
    giving = false;
  };

  const open = async (row: Row) => {
    if (row.open.getAttribute("aria-busy") === "true") return;
    row.open.setAttribute("aria-busy", "true");
    line.remove();
    try {
      const params = { name: OPEN_IN_ATLAS, arguments: { link: row.link } } as const;
      const result = await host.request({ method: "tools/call", params }, OPEN_SECONDS);
      const { isError, structuredContent } = result;
      if (isError !== true && isFields(structuredContent) && structuredContent.opened === true) {
        note(row, OPENED);
      } else note(row, refusal(result), true);
    } catch (refused) {
      if (why(refused) === UNANSWERED) note(row, UNANSWERED_OPEN, true);
      else note(row, OVER.test(why(refused)) ? SESSION_OVER : NO_ANSWER, true);
    }
    row.open.removeAttribute("aria-busy");
  };

  const refuse = () => {
    ended = true;
    drawSentence(main, NO_CARD);
  };
  const show = (result: Record<string, unknown>) => {
    const card = result.isError === true ? null : readCard(result.structuredContent);
    if (card === null) {
      refuse();
      return;
    }
    ended = true;
    drawn = drawCard(main, card);
    for (const row of drawn.rows) {
      row.pick.addEventListener("click", () => void pick(row));
      row.open.addEventListener("click", () => void open(row));
    }
  };

  const host = connect(view, (method, params) => {
    if (method === "ui/notifications/host-context-changed") setContext(params);
    else if (ended) return;
    else if (method === "ui/notifications/tool-input") {
      drawPlaces(main, placesFor(params.arguments));
    } else if (method === "ui/notifications/tool-result") show(params);
    else if (method === "ui/notifications/tool-cancelled") refuse();
  });

  let height = 0;
  const report = () => {
    const now = Math.ceil(main.getBoundingClientRect().height);
    if (now === height || now === 0) return;
    height = now;
    host.send({ method: "ui/notifications/size-changed", params: { height } });
  };

  setContext({});
  drawPlaces(main, 1);
  host
    .request({
      method: "ui/initialize",
      params: {
        protocolVersion: PROTOCOL_VERSION,
        appInfo: { name: "keeper-atlas-card", version: "1" },
        appCapabilities: {},
      },
    })
    .then((result) => {
      setContext(result.hostContext);
      host.send({ method: "ui/notifications/initialized" });
      report();
      new ResizeObserver(report).observe(main);
    }, refuse);
}
