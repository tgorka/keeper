// What an agent's model is told of a pick, read from the requests the stand-in kept.

/** Every text in `value`, however deep, with how often it is there. */
function textsOf(value, found = new Map()) {
  if (typeof value === "string") found.set(value, (found.get(value) ?? 0) + 1);
  else if (value !== null && typeof value === "object") {
    for (const inner of Object.values(value)) textsOf(inner, found);
  }
  return found;
}

/**
 * The texts of the request `body` that no request of `earlier` had, or had fewer times: the whole
 * conversation goes to the model each time, and what is new may stand anywhere in it.
 */
export function newTexts(body, earlier) {
  const before = earlier.map((one) => textsOf(one));
  return [...textsOf(body)].flatMap(([text, times]) => {
    const had = Math.max(0, ...before.map((texts) => texts.get(text) ?? 0));
    return Array(Math.max(0, times - had)).fill(text);
  });
}

/**
 * {@link wrongWithPick} of every request of the turn that `text` began, each `null` or what is wrong:
 * `turn` are the requests kept since, whatever they are for. The first that holds `text` tells of the
 * pick; any other new one, before it or after, tells nothing of a stone that no request told before.
 */
export function wrongInTurn(turn, earlier, text, asked) {
  const at = turn.findIndex((body) => JSON.stringify(body).includes(text));
  if (at === -1) return "no request holds the message";
  for (const [n, body] of turn.entries()) {
    const before = [...earlier, ...turn.slice(0, n)];
    if (n === at) {
      const wrong = wrongWithPick(body, before, asked);
      if (wrong !== null) return wrong;
      continue;
    }
    const all = newTexts(body, before).join("\n");
    const more = ["keeper_picked", ...asked.links, ...asked.titles].find((one) =>
      all.includes(one),
    );
    if (more !== undefined) return `request ${n + 1} of the turn tells of ${more} too`;
  }
  return null;
}

/**
 * What is wrong with how `body` tells the model of the one pick `link`, `null` when nothing is: the
 * pick once, its link once, no other of `links`, and none of `titles`, in all that is new.
 */
export function wrongWithPick(body, earlier, { link, links, titles }) {
  const all = newTexts(body, earlier).join("\n");
  const times = (word) => all.split(word).length - 1;
  if (times("keeper_picked") !== 1) return `keeper_picked is there ${times("keeper_picked")} times`;
  if (times(link) !== 1) return `the link is there ${times(link)} times`;
  const other = links.find((one) => one !== link && all.includes(one));
  if (other !== undefined) return `another link is there: ${other}`;
  const title = titles.find((one) => all.includes(one));
  return title === undefined ? null : `a title is there: ${title}`;
}
