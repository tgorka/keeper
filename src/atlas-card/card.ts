/**
 * The atlas card's behaviour (companion E04 S3): it says hello to its host, draws `show_atlas`'s
 * answer once, gives the host the links the person picks and asks keeper to open one. It holds no
 * act but those two and decides nothing (E04-REQ-06).
 */
import { LIMITS, OPEN_IN_ATLAS, PROTOCOL_VERSION, pickedContext, readCard } from "./contract";
import { connect, isFields } from "./host";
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
/** The host could not run the open at all: with T3, mostly the agent's session is over (E04-REQ-07). */
export const SESSION_OVER =
  "This conversation cannot reach keeper now. Send a message in it, then open the stone again.";
export const NOT_TAKEN =
  "The conversation did not take this, so your picks are as before. Try again.";

/** The longest sentence of keeper's a row shows. */
const SENTENCE_CHARS = 200;

/** keeper's own sentence in a tool error, `code: sentence`, or the page's when it has none. */
function refusal(result: Record<string, unknown>): string {
  const [first] = Array.isArray(result.content) ? result.content : [];
  const text = isFields(first) && typeof first.text === "string" ? first.text : "";
  const sentence = text.replace(/^[a-z_]+: /, "").trim();
  return sentence === "" || sentence.length > SENTENCE_CHARS || /\p{Cc}/u.test(sentence)
    ? NOT_OPENED
    : sentence;
}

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

  const setContext = (changes: unknown) => {
    if (isFields(changes)) context = { ...context, ...changes };
    applyTheme(root, context);
  };

  /** Tells a screen reader; a new node, so that the same sentence is said again. */
  const say = (sentence: string) => said.replaceChildren(document.createTextNode(sentence));
  const note = (row: Row, sentence: string, wrong = false) => {
    row.note.textContent = sentence;
    row.note.hidden = sentence === "";
    row.note.classList.toggle("wrong", wrong);
    if (sentence !== "") say(sentence);
  };
  /** A new act ends what the last one said: a sentence is about now, and twelve would not fit. */
  const endNotes = () => {
    for (const row of drawn?.rows ?? []) note(row, "");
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
    endNotes();
    wanted = wanted.includes(row.link)
      ? wanted.filter((link) => link !== row.link)
      : [...wanted, row.link];
    showPicks();
    if (giving) return;
    giving = true;
    while (!same(wanted, given)) {
      const next = wanted;
      try {
        await host.request({ method: "ui/update-model-context", params: pickedContext(next) });
        given = next;
        if (same(wanted, given)) say(pickedText(given.length));
      } catch {
        // Every change still on its way is lost with this one, whichever click began it.
        const lost = drawn?.rows.filter(
          ({ link }) => wanted.includes(link) !== given.includes(link),
        );
        wanted = given;
        for (const one of lost ?? []) note(one, NOT_TAKEN, true);
      }
      showPicks();
    }
    giving = false;
  };

  const open = async (row: Row) => {
    if (row.open.getAttribute("aria-busy") === "true") return;
    row.open.setAttribute("aria-busy", "true");
    endNotes();
    try {
      const result = await host.request({
        method: "tools/call",
        params: { name: OPEN_IN_ATLAS, arguments: { link: row.link } },
      });
      if (result.isError === true) note(row, refusal(result), true);
      else note(row, OPENED);
    } catch {
      note(row, SESSION_OVER, true);
    }
    row.open.removeAttribute("aria-busy");
  };

  const show = (result: Record<string, unknown>) => {
    const card = result.isError === true ? null : readCard(result.structuredContent);
    if (card === null) {
      drawSentence(main, NO_CARD);
      return;
    }
    drawn = drawCard(main, card);
    for (const row of drawn.rows) {
      row.pick.addEventListener("click", () => void pick(row));
      row.open.addEventListener("click", () => void open(row));
    }
  };

  const host = connect(view, (method, params) => {
    if (method === "ui/notifications/host-context-changed") setContext(params);
    // The answer is a dated record: once drawn, nothing replaces it.
    else if (drawn !== null) return;
    else if (method === "ui/notifications/tool-input") {
      drawPlaces(main, placesFor(params.arguments));
    } else if (method === "ui/notifications/tool-result") show(params);
    else if (method === "ui/notifications/tool-cancelled") drawSentence(main, NO_CARD);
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
    .then(
      (result) => {
        setContext(result.hostContext);
        host.send({ method: "ui/notifications/initialized" });
        report();
        new ResizeObserver(report).observe(main);
      },
      () => drawSentence(main, NO_CARD),
    );
}
