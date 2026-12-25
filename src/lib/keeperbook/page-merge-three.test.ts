/** K1-REQ-02: three people on one page. */
import { it } from "vitest";
import { prove } from "./page-model-harness";

it("loses nothing of three people and looks the same to all", () => {
  prove(3, 10_001, 120, 120);
});
