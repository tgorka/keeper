/**
 * What stands where on the shelf, of a drive full of equal times, look-alike folders and accents. The answers below were recorded
 * from the shelf before its order, its notebooks and its search came from `lib/notes/one`; they are not to change with it.
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, expect, it } from "vitest";
import { KeeperbookShelf } from "./index";
import { FakeShelf, HOME, note, notebook, page } from "./test/fake-shelf";

const FIELD = notebook("Field");
const FIELD_TWO = notebook("Field two");
const CLOSED = notebook("Closed", { writable: false });
const BOOKS = [FIELD, FIELD_TWO, CLOSED, null];
const WORDS = ["Łąka", "ridge", "Ridge", "Émile", "lake", "Żółw path", "Plan"];
const FOLDERS = ["wiki", FIELD.path, `${FIELD.path}/deep`, FIELD_TWO.path, "work/ridge", ""];

/** An id that says nothing of the order. */
const mixed = (n: number) => ((n * 7919) % 997).toString(36).padStart(2, "0");

function drive() {
  const pages = Array.from({ length: 24 }, (_, n) =>
    page(`${WORDS[n % 7]} ${n}`, [500, 500, 0, 900, 120][n % 5], {
      id: `p${mixed(n)}`,
      notebook: BOOKS[n % 4],
    }),
  );
  const notes = Array.from({ length: 70 }, (_, n) => {
    const folder = FOLDERS[n % 6];
    const path = `${folder === "" ? "" : `${folder}/`}${WORDS[n % 7]} ${n}.md`;
    return {
      ...note(`${WORDS[n % 7]} ${n}`, path, [0, 500, 500, 77, 900][n % 5]),
      id: `o${mixed(n + 100)}`,
    };
  });
  return new FakeShelf({
    drives: [HOME],
    notebooks: BOOKS.flatMap((one) => one ?? []),
    pages,
    notes,
  });
}

beforeEach(() => {
  URL.createObjectURL = () => "blob:thumbnail";
  URL.revokeObjectURL = () => {};
  // biome-ignore lint/suspicious/noDocumentCookie: forgets the drive of the test before
  document.cookie = "keeper_keeperbook_drive=; max-age=0; path=/";
});

const numbers = (selector: string) =>
  [...document.querySelectorAll(selector)]
    .map((one) => /\d+/.exec(one.querySelector("[title], .font-medium")?.textContent ?? "")?.[0])
    .join(" ");

function shown() {
  const more = screen.queryByRole("button", { name: "Show more notes" });
  if (more !== null) fireEvent.click(more);
  return { pages: numbers("[data-page-tile]"), notes: numbers("[data-shelf-note]") };
}

it("stands as it always did", async () => {
  const { container } = render(
    <KeeperbookShelf
      shelf={drive()}
      onOpenPage={() => {}}
      onLeave={null}
      draw={async () => null}
    />,
  );
  await waitFor(() =>
    expect(container.querySelector("main")).toHaveAttribute("aria-busy", "false"),
  );
  await screen.findByRole("heading", { name: "Other notes" });
  const nav = within(screen.getByRole("navigation"));
  const all: Record<string, ReturnType<typeof shown>> = { recent: shown() };
  for (const query of ["ridge", "lak", "zolw PATH", "emile 1", "nothing"]) {
    fireEvent.change(screen.getByLabelText("Find a note"), { target: { value: query } });
    await waitFor(() =>
      expect(screen.queryAllByText("No notes found.")).toHaveLength(query === "nothing" ? 1 : 0),
    );
    all[query] = shown();
  }
  for (const { name } of [FIELD, FIELD_TWO, CLOSED]) {
    fireEvent.click(nav.getByRole("button", { name }));
    all[name] = shown();
  }
  expect(all).toMatchInlineSnapshot(`
    {
      "Closed": {
        "notes": "",
        "pages": "18 10 6 14 22 2",
      },
      "Field": {
        "notes": "19 49 14 44 56 37 2 1 67 32 31 62 61 26 7 38 68 13 43 8 55 20 50 25",
        "pages": "8 0 16 20 4 12",
      },
      "Field two": {
        "notes": "39 69 9 57 21 51 27 3 33 63 15 45",
        "pages": "13 5 21 1 9 17",
      },
      "emile 1": {
        "notes": "17 31 10",
        "pages": "13 8 23 3 18 0 16 15 11 10 6 5 21 20 1 14 9 4 19 17 12 7 22 2",
      },
      "lak": {
        "notes": "39 4 49 14 56 21 67 32 46 11 42 7 53 18 63 28 35 0 60 25",
        "pages": "13 8 23 3 18 0 16 15 11 10 6 5 21 20 1 14 9 4 19 17 12 7 22 2",
      },
      "nothing": {
        "notes": "",
        "pages": "13 8 23 3 18 0 16 15 11 10 6 5 21 20 1 14 9 4 19 17 12 7 22 2",
      },
      "recent": {
        "notes": "39 4 54 19 69 34 49 14 64 29 44 9 59 24 57 22 56 21 37 2 36 1 52 17 51 16 67 32 66 31 47 12 46 11 62 27 61 26 42 7 41 6 38 3 53 18 68 33 48 13 63 28 43 8 58 23 55 20 35 0 50 15 65 30 45 10 60 25 40 5",
        "pages": "13 8 23 3 18 0 16 15 11 10 6 5 21 20 1 14 9 4 19 17 12 7 22 2",
      },
      "ridge": {
        "notes": "64 29 44 9 57 22 37 2 36 1 51 16 43 8 58 23 50 15 65 30",
        "pages": "13 8 23 3 18 0 16 15 11 10 6 5 21 20 1 14 9 4 19 17 12 7 22 2",
      },
      "zolw PATH": {
        "notes": "54 19 47 12 61 26 68 33 40 5",
        "pages": "13 8 23 3 18 0 16 15 11 10 6 5 21 20 1 14 9 4 19 17 12 7 22 2",
      },
    }
  `);
});
