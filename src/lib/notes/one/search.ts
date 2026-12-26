/** Finding a note by its title, as every place that lists notes does it. */

/** `text` without accents and capitals. */
export const plain = (text: string): string =>
  text
    .normalize("NFD")
    .replace(/\p{Diacritic}/gu, "")
    .toLowerCase()
    .replace(/ł/g, "l");

/** Whether every word of `query` stands in `title`; accents and capitals do not matter. */
export function titleMatches(title: string, query: string): boolean {
  const within = plain(title);
  return plain(query)
    .split(/\s+/)
    .every((word) => within.includes(word));
}
