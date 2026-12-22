/**
 * The page behind `ui://keeper/atlas/v1` (companion E04, D-51). A stand-in until story 3 draws the
 * card: it sends its host nothing. `bun run build:atlas-card` builds it into `keeper-cli`.
 */
import "./card.css";

const card = document.getElementById("card");
if (card !== null) card.textContent = "This card is not built yet.";
