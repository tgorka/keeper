/**
 * The slash command of a thing the person saved, made of its title (MW/AD-3). Rust makes and keeps it
 * (`keeper_settings::journey_command`); this is the same rule for the moment an answer takes, held to it
 * by the vectors beside that file.
 */
export const COMMAND_MAX = 40;

/** Letters that are no letter with an accent, as they are written without them. */
const WHOLE: Readonly<Record<string, string>> = {
  ł: "l",
  ø: "o",
  đ: "d",
  ð: "d",
  þ: "th",
  ß: "ss",
  æ: "ae",
  œ: "oe",
  ı: "i",
  "'": "",
  "’": "",
};

const cut = (name: string, most: number) => name.slice(0, most).replace(/-+$/, "");

/** Whether `name` can be a command, without its slash. */
export const admitsCommand = (name: string): boolean =>
  name.length <= COMMAND_MAX && /^[a-z\d][a-z\d-]*$/.test(name);

/** `text` in small letters without their accents, its dashes and spaces as they are. */
export const folded = (text: string): string =>
  text
    .toLowerCase()
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/[łøđðþßæœı'’]/g, (letter) => WHOLE[letter] ?? "");

export function commandOf(title: string): string {
  const plain = folded(title)
    .replace(/[^a-z\d]+/g, "-")
    .replace(/^-/, "");
  return cut(plain, COMMAND_MAX) || "saved";
}

/** `name`, or the first of `name-2`, `name-3`, … that is not `taken`. */
export function freeCommand(name: string, taken: (name: string) => boolean): string {
  for (let n = 1, one = name; ; n += 1, one = `${cut(name, COMMAND_MAX - `-${n}`.length)}-${n}`) {
    if (!taken(one)) return one;
  }
}
