import { BAND_HEIGHT } from "../types";

/** Bands below the picture that are read too: a stroke may begin there and reach up. */
const BELOW = 6;

/**
 * The beginning of a page's text, as a page of its own: everything above its bands and the first bands that a
 * picture of `height` page units shows. A page of hundreds of kilobytes is then read as fast as a short one.
 * What a merge moved from here to a place further down shows where it was until somebody writes on the page.
 */
export function topOfPage(text: string, height: number): string {
  let bands = Math.ceil(height / BAND_HEIGHT) + BELOW;
  let at = text.indexOf("<section");
  while (at !== -1 && bands > 0) {
    bands -= 1;
    at = text.indexOf("<section", at + 1);
  }
  return at === -1 ? text : `${text.slice(0, at)}</main>\n</body>\n</html>\n`;
}
