/**
 * How a page of Keeperbook is marked in a row of the river (story 3.4): a sheet with a stroke on it, and PAGE where
 * another file has its extension. It stands in the river's own chunk, so it is no more than this.
 */
import type { SVGProps } from "react";
import { pageRowTitle } from "@/lib/keeperbook/river/page-row";

/** Drawn like the river's other icons, which size and colour it by their class. */
export const PageIcon = (props: SVGProps<SVGSVGElement>) => (
  <svg
    aria-hidden="true"
    viewBox="0 0 24 24"
    width="24"
    height="24"
    fill="none"
    stroke="currentColor"
    strokeWidth="2"
    strokeLinecap="round"
    strokeLinejoin="round"
    {...props}
  >
    <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M8 17c1-5 3-6 3.5-3s2 2 4.5-1" />
  </svg>
);

/** What `fileType` answers for a page, with the title it is shown by; `null` for any other file. */
export function pageFileType(title: string, extension?: string | null) {
  const name = pageRowTitle(title, extension);
  if (name === null) return null;
  const badge = (
    <>
      <span aria-hidden>PAGE</span>
      <span className="sr-only">Keeperbook page</span>
    </>
  );
  return { Icon: PageIcon, tone: "page", title: name, badge };
}
