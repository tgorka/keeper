/** A letter of the map's does its work a moment after its press (`lib/typed-ahead.ts`): what a test waits for before it says that one did something, or nothing. */
import { act } from "@testing-library/react";
import { BUSY_MS, IN_TIME_MS, STEP_MS } from "@/lib/typed-ahead";

/** Until the page was free for `ms`, counted as a letter counts it: a machine under load is not free, and the clock alone says nothing. */
export const freeFor = async (ms: number) => {
  for (let left = ms; left > 0; ) {
    const asked = performance.now();
    await act(async () => {
      await new Promise((done) => setTimeout(done, STEP_MS));
    });
    if (performance.now() - asked <= BUSY_MS) left -= STEP_MS;
  }
};

/** Until each letter pressed before this has had its turn. */
export const itsTurn = () => freeFor(IN_TIME_MS + STEP_MS);
