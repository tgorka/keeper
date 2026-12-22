/** Keep, pin and forget at the head of the search stone (E06-REQ-30), by keyboard and by pointer. */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import type { SavedSearch } from "./contract";
import { KeepSearch, type KeepSearchProps } from "./keep-search";
import { newSearch } from "./kept-search";

const harbor: SearchQuestion = { ...NO_QUESTION, text: "harbor" };
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const field = () => screen.getByRole<HTMLInputElement>("textbox", { name: "Name of this search" });
/** A press as a browser makes it: the control has the focus, then it is clicked. */
function press(name: string | RegExp) {
  act(() => button(name).focus());
  fireEvent.click(button(name));
}
const write = (value: string) => fireEvent.change(field(), { target: { value } });
/** What Enter in the field is to a form. */
const enter = () => fireEvent.submit(field());

/** The stone around it: what is kept changes when it is pressed, as the port changes it. */
function Head(props: Partial<KeepSearchProps> & { first?: SavedSearch | null }) {
  const { first = null, question = harbor, ...rest } = props;
  const [kept, setKept] = useState(first);
  const [pinned, setPinned] = useState(props.pinned ?? false);
  return (
    <KeepSearch
      question={question}
      onKeep={(name) => {
        setKept(newSearch(question, name));
      }}
      onForget={() => {
        setKept(null);
        setPinned(false);
      }}
      onPin={() => setPinned(!pinned)}
      {...rest}
      kept={kept}
      pinned={pinned}
    />
  );
}

describe("KeepSearch", () => {
  it("keeps under the words by Enter alone, or under a name written over them", async () => {
    const { unmount } = render(<Head />);
    press("Keep this search");
    expect(field()).toHaveFocus();
    expect(field()).toHaveValue("harbor");
    // Written over by the first key.
    expect([field().selectionStart, field().selectionEnd]).toEqual([0, 6]);
    enter();
    // The next key is for what stands where the field was.
    await waitFor(() => expect(button("Pin harbor")).toHaveFocus());
    expect(screen.queryByRole("textbox")).toBeNull();
    unmount();

    render(<Head />);
    press("Keep this search");
    write(" Fees ");
    enter();
    await waitFor(() => expect(button("Pin Fees")).toHaveFocus());
    press("Pin Fees");
    await act(async () => {});
    expect(button("Pinned. Take the flag of Fees down")).toHaveFocus();
  });

  it("takes the question back on Escape, which goes no further, and on its button", () => {
    const onKeep = vi.fn();
    const outside = vi.fn();
    render(
      // biome-ignore lint/a11y/noStaticElementInteractions: the map hears the keys of its stones.
      <div onKeyDown={outside}>
        <Head onKeep={onKeep} />
      </div>,
    );
    press("Keep this search");
    outside.mockClear();
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(outside).not.toHaveBeenCalled();
    expect(button("Keep this search")).toHaveFocus();
    press("Keep this search");
    press("Do not keep it");
    expect(button("Keep this search")).toBeInTheDocument();
    expect(onKeep).not.toHaveBeenCalled();
  });

  it("says why it was not kept, and leaves the name to try again", async () => {
    const full = "keeper keeps up to 64 searches. Forget one first.";
    // As Rust refuses it, and as an act does.
    const refusal = { code: "invalid", message: full, accountId: null, retriable: false };
    const onKeep = vi.fn().mockRejectedValueOnce(refusal).mockResolvedValueOnce(full);
    vi.spyOn(console, "error").mockImplementation(() => {});
    render(<Head onKeep={onKeep} />);
    press("Keep this search");
    write("Fees");
    enter();
    expect(await screen.findByRole("alert")).toHaveTextContent(full);
    expect(field()).toHaveValue("Fees");
    enter();
    await waitFor(() => expect(onKeep).toHaveBeenCalledTimes(2));
    expect(await screen.findByRole("alert")).toHaveTextContent(full);
    vi.restoreAllMocks();
  });

  it("gives the written name back when what showed as kept at once is refused", async () => {
    let refuse = () => {};
    // As `keptPlaces` changes it: shown before it is answered, and taken back.
    function Port() {
      const [kept, setKept] = useState<SavedSearch | null>(null);
      return (
        <KeepSearch
          question={harbor}
          kept={kept}
          pinned={false}
          onKeep={(name) => {
            setKept(newSearch(harbor, name));
            return new Promise((resolve) => {
              refuse = () => {
                setKept(null);
                resolve("No.");
              };
            });
          }}
          onForget={() => {}}
          onPin={() => {}}
        />
      );
    }
    render(<Port />);
    press("Keep this search");
    write("Fees");
    enter();
    expect(button("Pin Fees")).toBeInTheDocument();
    await act(async () => refuse());
    expect(field()).toHaveValue("Fees");
    expect(field()).toHaveFocus();
    expect(screen.getByRole("alert")).toHaveTextContent("No.");
  });

  it("keeps once however often it is pressed while it is on its way", async () => {
    let done = () => {};
    const onKeep = vi.fn(() => new Promise<null>((resolve) => (done = () => resolve(null))));
    render(<Head onKeep={onKeep} />);
    fireEvent.click(button("Keep this search"));
    fireEvent.click(button("Keep it"));
    fireEvent.click(button("Keep it"));
    expect(onKeep).toHaveBeenCalledTimes(1);
    await act(async () => done());
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("forgets at once without a flag, and asks once when one is up", async () => {
    const { unmount } = render(<Head first={newSearch(harbor)} />);
    press("Forget harbor");
    await waitFor(() => expect(button("Keep this search")).toHaveFocus());
    unmount();

    render(<Head first={newSearch(harbor)} pinned />);
    press("Forget harbor");
    const question = screen.getByRole("group", { name: "Forget it and its flag?" });
    expect(question).toContainElement(document.activeElement as HTMLElement);
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    expect(button("Forget harbor")).toHaveFocus();
    expect(button(/^Pinned\./)).toBeInTheDocument();
    press("Forget harbor");
    press("Forget harbor");
    await waitFor(() => expect(button("Keep this search")).toHaveFocus());
  });

  it("drops a name half written when another answer stands up", () => {
    const { rerender } = render(<Head />);
    press("Keep this search");
    write("Fees");
    rerender(<Head question={{ ...harbor, text: "crane" }} />);
    press("Keep this search");
    expect(field()).toHaveValue("crane");
  });

  it("has a name for every control", async () => {
    const { container } = render(
      <>
        <Head />
        <Head first={newSearch(harbor)} pinned />
      </>,
    );
    press("Keep this search");
    press("Forget harbor");
    const { violations } = await axe.run(container, { resultTypes: ["violations"] });
    expect(violations.filter(({ impact }) => impact !== "minor").map(({ id }) => id)).toEqual([]);
  });
});
