/** The copies of picked files keeper leaves alone are named to the person, in Rust's words. */
import { render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { PickedCopies } from "./picked-copies";

const left = vi.hoisted(() => vi.fn());
vi.mock("@/lib/ipc/client", () => ({ pickedLeft: left }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

// In braces: a function that is returned here is called after the test.
beforeEach(() => {
  left.mockReset();
});

it("says what Rust says and names each copy, two of one name too", async () => {
  left.mockResolvedValue({ sentence: "2 copies are here.", files: ["a.pdf, 1 KB", "a.pdf, 1 KB"] });
  render(<PickedCopies open />);
  expect(await screen.findByText("2 copies are here.")).toBeInTheDocument();
  expect(screen.getAllByText("a.pdf, 1 KB")).toHaveLength(2);
  expect(screen.queryByRole("button")).toBeNull();
});

it.each([
  ["there is nothing to say", { sentence: null, files: [] }],
  ["Rust cannot say", null],
])("is not there while %s", async (_, answer) => {
  if (answer) left.mockResolvedValue(answer);
  else left.mockRejectedValue(new Error("no"));
  const { container } = render(<PickedCopies open />);
  await waitFor(() => expect(left).toHaveBeenCalledTimes(1));
  await Promise.resolve();
  expect(container).toBeEmptyDOMElement();
});

it("asks nothing while Settings is closed", () => {
  render(<PickedCopies open={false} />);
  expect(left).not.toHaveBeenCalled();
});
