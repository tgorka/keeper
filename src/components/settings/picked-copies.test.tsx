/** The copies of picked files that are left are named in Rust's words, and go only when confirmed. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import type { PickedAskVm } from "@/lib/ipc/gen/PickedAskVm";
import type { PickedLeftVm } from "@/lib/ipc/gen/PickedLeftVm";
import { PickedCopies } from "./picked-copies";

const ipc = vi.hoisted(() => ({ left: vi.fn(), remove: vi.fn() }));
vi.mock("@/lib/ipc/client", () => ({ pickedLeft: ipc.left, pickedDelete: ipc.remove }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const NONE: PickedLeftVm = {
  sentence: null,
  files: [],
  more: null,
  all: null,
  said: null,
  looking: false,
};
const ask = (id: string, known: boolean): PickedAskVm => ({
  label: `Delete the copy of ${id}`,
  question: `Delete the copy of “${id}”?`,
  says: known ? "The same content is in Docs." : "keeper knows no second copy of it.",
  ids: [id],
  known,
});
const LEFT: PickedLeftVm = {
  sentence: "4 copies are here.",
  files: [
    { id: "1", text: "a.pdf, 1 KB", ask: ask("a.pdf", true) },
    { id: "2", text: "b.pdf, 1 KB", ask: ask("b.pdf", true) },
    { id: "3", text: "c.pdf, 1 KB", ask: ask("c.pdf", false) },
    { id: "4", text: "d.pdf, 1 KB. An upload still needs it.", ask: null },
  ],
  more: "And 7 more, none of them longer.",
  all: {
    label: "Delete the 2 with a second copy",
    question: "Delete 2 copies (2 KB)?",
    says: "The same content of each is in one of your drives.",
    ids: ["a.pdf", "b.pdf"],
    known: true,
  },
  said: null,
  looking: false,
};

// In braces: a function that is returned here is called after the test.
beforeEach(() => {
  ipc.left.mockReset();
  ipc.remove.mockReset();
});

const button = (name: string) => screen.getByRole("button", { name, hidden: true });
async function asks(name: string) {
  fireEvent.click(button(name));
  return within(await screen.findByRole("alertdialog"));
}

it("deletes one copy once the person has read whether there is a second", async () => {
  ipc.left.mockResolvedValue(LEFT);
  const files = LEFT.files.filter((file) => file.id !== "3");
  ipc.remove.mockResolvedValue({ ...LEFT, files, sentence: "3 copies are here." });
  render(<PickedCopies open />);
  await screen.findByText("4 copies are here.");
  expect(ipc.left.mock.calls).toEqual([[true]]);
  expect(screen.getByText(/^And 7 more/)).toBeInTheDocument();
  let dialog = await asks("Delete the copy of c.pdf");
  expect(dialog.getByText("keeper knows no second copy of it.")).toBeInTheDocument();
  fireEvent.click(dialog.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  expect(ipc.remove).not.toHaveBeenCalled();
  await waitFor(() => expect(button("Delete the copy of c.pdf")).toHaveFocus());

  dialog = await asks("Delete the copy of c.pdf");
  fireEvent.click(dialog.getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("3 copies are here.")).toBeInTheDocument();
  expect(screen.getByRole("status")).toHaveTextContent("Deleted.");
  // Its button is gone with it: the focus stays in the list.
  await waitFor(() => expect(screen.getByText("Show them")).toHaveFocus());
  expect(ipc.remove.mock.calls).toEqual([[["c.pdf"], false]]);
});

it("keeps the focus when the last copy goes", async () => {
  ipc.left.mockResolvedValue(LEFT);
  ipc.remove.mockResolvedValue(NONE);
  render(<PickedCopies open />);
  await screen.findByText("4 copies are here.");
  const dialog = await asks("Delete the copy of c.pdf");
  fireEvent.click(dialog.getByRole("button", { name: "Delete" }));
  await waitFor(() => expect(screen.getByRole("status").parentElement).toHaveFocus());
  expect(screen.getByRole("status")).toHaveTextContent("Deleted.");
});

it("deletes together only what has a second copy, and says why something stayed", async () => {
  ipc.left.mockResolvedValue(LEFT);
  ipc.remove.mockResolvedValue({ ...LEFT, said: "An upload still needs “b.pdf”, so it stays." });
  render(<PickedCopies open />);
  await screen.findByText("4 copies are here.");
  const dialog = await asks("Delete the 2 with a second copy");
  fireEvent.click(dialog.getByRole("button", { name: "Delete" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("so it stays");
  expect(ipc.remove.mock.calls).toEqual([[["a.pdf", "b.pdf"], true]]);
  // What an upload needs has no button at all.
  expect(screen.queryByRole("button", { name: /d\.pdf/, hidden: true })).toBeNull();
});

it("cannot be cancelled once it deletes, and says when that failed", async () => {
  ipc.left.mockResolvedValue(LEFT);
  let fail: () => void = () => {};
  ipc.remove.mockReturnValue(
    new Promise((_, no) => {
      fail = () => no({ code: "x", message: "The disk said no." });
    }),
  );
  render(<PickedCopies open />);
  await screen.findByText("4 copies are here.");
  const dialog = await asks("Delete the copy of a.pdf");
  fireEvent.click(dialog.getByRole("button", { name: "Delete" }));
  expect(dialog.getByRole("button", { name: "Cancel" })).toBeDisabled();
  fireEvent.keyDown(screen.getByRole("alertdialog"), { key: "Escape" });
  expect(screen.getByRole("alertdialog")).toBeInTheDocument();
  fail();
  expect(await screen.findByRole("alert")).toHaveTextContent("The disk said no.");
  expect(screen.getByText("4 copies are here.")).toBeInTheDocument();
});

it("offers nothing while keeper looks, and asks again until it is done", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    const files = LEFT.files.map((file) => ({ ...file, ask: null }));
    ipc.left.mockResolvedValueOnce({ ...LEFT, files, all: null, looking: true });
    ipc.left.mockRejectedValueOnce(new Error("no"));
    ipc.left.mockResolvedValue(LEFT);
    render(<PickedCopies open />);
    expect(await screen.findByText(/keeper is looking for second copies/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Delete/, hidden: true })).toBeNull();
    await act(async () => void (await vi.advanceTimersByTimeAsync(2_000)));
    expect(ipc.left.mock.calls).toEqual([[true], [false]]);
    await act(async () => void (await vi.advanceTimersByTimeAsync(2_000)));
    expect(button("Delete the copy of a.pdf")).toBeInTheDocument();
    await act(async () => void (await vi.advanceTimersByTimeAsync(10_000)));
    expect(ipc.left).toHaveBeenCalledTimes(3);
  } finally {
    vi.useRealTimers();
  }
});

it("asks again too when keeper looks after a delete, and keeps what was said", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    ipc.left.mockResolvedValue(LEFT);
    const files = LEFT.files.map((file) => ({ ...file, ask: null }));
    const said = "keeper looks through your drives just now, so it deleted nothing.";
    ipc.remove.mockResolvedValue({ ...LEFT, files, all: null, looking: true, said });
    render(<PickedCopies open />);
    await screen.findByText("4 copies are here.");
    const dialog = await asks("Delete the copy of a.pdf");
    fireEvent.click(dialog.getByRole("button", { name: "Delete" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(said);
    await act(async () => void (await vi.advanceTimersByTimeAsync(2_500)));
    expect(button("Delete the copy of a.pdf")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent(said);
  } finally {
    vi.useRealTimers();
  }
});

it.each([
  ["there is nothing to say", NONE],
  ["Rust cannot say", null],
])("is not there while %s", async (_, answer) => {
  if (answer) ipc.left.mockResolvedValue(answer);
  else ipc.left.mockRejectedValue(new Error("no"));
  const { container } = render(<PickedCopies open />);
  await waitFor(() => expect(ipc.left).toHaveBeenCalledTimes(1));
  await Promise.resolve();
  expect(container).toBeEmptyDOMElement();
});

it("asks nothing while Settings is closed", () => {
  render(<PickedCopies open={false} />);
  expect(ipc.left).not.toHaveBeenCalled();
});
