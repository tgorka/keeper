// Synthetic desktop for the paired operations harness. Private stdin/stdout
// only. These controls never exist in the app or in an agent's tool list.
import { createInterface } from "node:readline";
import { PairedView, type Ref } from "../src/lib/context-view/paired-view";

let window: PairedView | undefined;
const effects: Ref[] = [];
function handle(line: string) {
  const { op, target, items, expires_at_ms, allow, revision, intent } = JSON.parse(line);
  if (op === "pair") {
    window?.close();
    window = new PairedView({
      target,
      allowed: items,
      expires_at_ms,
      clock: Date.now,
      highlight: (ref) => {
        effects.push(ref);
        return true;
      },
    });
    return true;
  }
  if (!window) throw new Error("No test window");
  switch (op) {
    case "share":
      window.share(items, allow);
      break;
    case "change":
      window.update(items);
      break;
    case "read":
      return window.read(revision);
    case "present":
      return window.present(target, intent);
    case "effects":
      return effects;
    case "close":
      window.close();
      break;
    case "disconnect":
      window.disconnect();
      break;
    default:
      throw new Error("Unknown desktop operation");
  }
  return true;
}

for await (const line of createInterface({ input: process.stdin })) {
  process.stdout.write(`${JSON.stringify(handle(line))}\n`);
}
