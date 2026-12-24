/**
 * Renders one room message's body as untrusted data (CV/AD-10, story 6.3).
 *
 * Reuses the agent answer renderer (`AgentAnswer`) so room text has the exact
 * same safety guarantees as every other agent view:
 * - Zero HTML rendering (`dangerouslySetInnerHTML`, `<img>`, `<a href>` are
 *   never produced). Raw HTML appears literally as characters.
 * - Links appear as plain text (`label (url)`), never clickable destinations.
 */
import { AgentAnswer } from "@/components/agents/agent-answer";

export interface RoomMessageBodyProps {
  body: string;
}

export function RoomMessageBody({ body }: RoomMessageBodyProps) {
  return <AgentAnswer body={body} />;
}
