/**
 * The page behind `ui://keeper/atlas/v1` (companion E04, D-51). `bun run build:atlas-card` builds it
 * into `keeper-cli`. What it does is `card.ts`'s; this file only starts it.
 */
import "./card.css";
import { startCard } from "./card";

startCard(window);
