/** Keeperbook's binding: one sentence and a way on when its chunk or its shelf fails. */
import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { KEEPERBOOK_FAILED_SENTENCE, LazyKeeperbookView } from "./keeperbook-view";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
const broken = vi.hoisted(() => ({ times: 1 }));
vi.mock("@/components/keeperbook/keeperbook-view", () => ({
  default: () => {
    if (broken.times > 0) throw new Error("the shelf threw");
    return <p>the shelf</p>;
  },
}));

it("blanks itself alone with a sentence, and Retry opens it again", async () => {
  const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
  render(<LazyKeeperbookView />);
  expect(await screen.findByRole("alert")).toHaveTextContent(KEEPERBOOK_FAILED_SENTENCE);
  broken.times = 0;
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("the shelf")).toBeInTheDocument();
  quiet.mockRestore();
});
