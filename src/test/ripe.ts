/** The half second in which a press may still be for what stood there before (`lib/presses.ts`). */
import { act } from "@testing-library/react";
import { RIPE_MS } from "@/lib/presses";

export const ripe = () =>
  act(async () => {
    await new Promise((done) => setTimeout(done, RIPE_MS + 20));
  });
