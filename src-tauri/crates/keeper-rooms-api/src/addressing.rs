//! CV/AD-10 addressee resolution (`syncular/README.md` *Rooms* § What an
//! addressee may be, pinned by `syncular/rooms.vectors.json`'s `addressing[]`).
//!
//! This is the single canonical implementation in keeper. The UI displays what
//! this rule resolves before sending, and `keeper-rooms` stamps the resolved
//! `to_actors` on every outgoing `room_messages` row.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Whether a room actor is a person or an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Person,
    Agent,
}

/// One current member of a room for addressee resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddressingMember {
    pub actor_id: String,
    pub kind: ActorKind,
}

/// Inputs to CV/AD-10 addressee resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddressingInput {
    pub sender: String,
    pub sender_kind: ActorKind,
    pub members: Vec<AddressingMember>,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub reply_to_author: Option<String>,
    #[serde(default)]
    pub speech_to_agent: bool,
}

/// Resolve `to_actors` according to CV/AD-10.
///
/// Rules:
/// 1. **Agent sender:** an agent **never** addresses an agent. If replying to a
///    current `person` member, returns `[that_person]`; otherwise returns all
///    current `person` members sorted ascending by UTF-8 bytes (`[]` if none).
/// 2. **Person sender:**
///    - Explicit `@`-mentions of other current members -> those distinct ids,
///      sorted ascending by UTF-8 bytes.
///    - Else reply (`reply_to_author`) to another current member -> `[author]`.
///    - Else if `speech_to_agent` is active and there is exactly one agent
///      member -> `[that_agent]`.
///    - Else if the room has exactly one person and exactly one agent ->
///      `[that_agent]`.
///    - Else all other current `person` members sorted ascending by UTF-8 bytes
///      (`[]` if the sender is the only person — never silently waking an agent
///      when multiple people or multiple agents are present).
#[must_use]
pub fn resolve_addressees(input: &AddressingInput) -> Vec<String> {
    if input.sender_kind == ActorKind::Agent {
        let people: BTreeSet<&str> = input
            .members
            .iter()
            .filter(|m| m.kind == ActorKind::Person)
            .map(|m| m.actor_id.as_str())
            .collect();
        if let Some(reply_author) = input.reply_to_author.as_deref() {
            if people.contains(reply_author) {
                return vec![reply_author.to_owned()];
            }
        }
        return people.into_iter().map(str::to_owned).collect();
    }

    let mut other_members: BTreeMap<&str, ActorKind> = BTreeMap::new();
    for member in &input.members {
        if member.actor_id != input.sender {
            other_members.insert(member.actor_id.as_str(), member.kind);
        }
    }

    let mentioned: BTreeSet<&str> = input
        .mentions
        .iter()
        .map(String::as_str)
        .filter(|actor_id| other_members.contains_key(actor_id))
        .collect();
    if !mentioned.is_empty() {
        return mentioned.into_iter().map(str::to_owned).collect();
    }

    if let Some(reply_author) = input.reply_to_author.as_deref() {
        if other_members.contains_key(reply_author) {
            return vec![reply_author.to_owned()];
        }
    }

    let all_agents: Vec<&str> = input
        .members
        .iter()
        .filter(|m| m.kind == ActorKind::Agent)
        .map(|m| m.actor_id.as_str())
        .collect();
    let person_count = input
        .members
        .iter()
        .filter(|m| m.kind == ActorKind::Person)
        .count();
    let sole_agent = (all_agents.len() == 1).then(|| all_agents[0]);

    if input.speech_to_agent {
        if let Some(agent) = sole_agent {
            return vec![agent.to_owned()];
        }
    }

    if person_count == 1 {
        if let Some(agent) = sole_agent {
            return vec![agent.to_owned()];
        }
    }

    other_members
        .into_iter()
        .filter(|&(_, kind)| kind == ActorKind::Person)
        .map(|(actor_id, _)| actor_id.to_owned())
        .collect()
}

/// Format a human-readable summary of who will receive a message before sending.
#[must_use]
pub fn addressing_summary(names: &[String], has_other_members: bool) -> String {
    match names {
        [] if !has_other_members => "Note to self (no other members)".to_owned(),
        [] => "No one addressed (mention someone or an agent with @)".to_owned(),
        [one] => format!("To {one}"),
        [first, second] => format!("To {first} and {second}"),
        many => {
            let head = &many[..many.len() - 1];
            let last = &many[many.len() - 1];
            format!("To {}, and {last}", head.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS_JSON: &str = include_str!("../../../../syncular/rooms.vectors.json");

    #[derive(Deserialize)]
    struct Vectors {
        addressing: Vec<AddressingVector>,
    }

    #[derive(Deserialize)]
    struct AddressingVector {
        name: String,
        sender: String,
        sender_kind: ActorKind,
        members: Vec<AddressingMember>,
        mentions: Vec<String>,
        reply_to_author: Option<String>,
        #[serde(default)]
        speech_to_agent: bool,
        expect: Vec<String>,
    }

    #[test]
    fn every_addressing_vector_passes() {
        let vectors: Vectors =
            serde_json::from_str(VECTORS_JSON).expect("parse rooms.vectors.json");
        assert!(
            !vectors.addressing.is_empty(),
            "rooms.vectors.json must define addressing vectors"
        );
        for case in vectors.addressing {
            let input = AddressingInput {
                sender: case.sender,
                sender_kind: case.sender_kind,
                members: case.members,
                mentions: case.mentions,
                reply_to_author: case.reply_to_author,
                speech_to_agent: case.speech_to_agent,
            };
            let actual = resolve_addressees(&input);
            assert_eq!(actual, case.expect, "vector failed: {}", case.name);
        }
    }

    #[test]
    fn agent_never_addresses_an_agent_even_with_mentions_and_speech_flag() {
        let input = AddressingInput {
            sender: "agent-a".to_owned(),
            sender_kind: ActorKind::Agent,
            members: vec![
                AddressingMember {
                    actor_id: "agent-a".to_owned(),
                    kind: ActorKind::Agent,
                },
                AddressingMember {
                    actor_id: "agent-b".to_owned(),
                    kind: ActorKind::Agent,
                },
            ],
            mentions: vec!["agent-b".to_owned()],
            reply_to_author: Some("agent-b".to_owned()),
            speech_to_agent: true,
        };
        assert!(resolve_addressees(&input).is_empty());
    }

    #[test]
    fn person_mentioning_self_falls_back_to_default() {
        let input = AddressingInput {
            sender: "person-a".to_owned(),
            sender_kind: ActorKind::Person,
            members: vec![
                AddressingMember {
                    actor_id: "person-a".to_owned(),
                    kind: ActorKind::Person,
                },
                AddressingMember {
                    actor_id: "agent-a".to_owned(),
                    kind: ActorKind::Agent,
                },
            ],
            mentions: vec!["person-a".to_owned()],
            reply_to_author: None,
            speech_to_agent: false,
        };
        assert_eq!(resolve_addressees(&input), vec!["agent-a".to_owned()]);
    }

    #[test]
    fn speech_to_agent_with_two_agents_does_not_pick_silently() {
        let input = AddressingInput {
            sender: "person-a".to_owned(),
            sender_kind: ActorKind::Person,
            members: vec![
                AddressingMember {
                    actor_id: "person-a".to_owned(),
                    kind: ActorKind::Person,
                },
                AddressingMember {
                    actor_id: "person-b".to_owned(),
                    kind: ActorKind::Person,
                },
                AddressingMember {
                    actor_id: "agent-a".to_owned(),
                    kind: ActorKind::Agent,
                },
                AddressingMember {
                    actor_id: "agent-b".to_owned(),
                    kind: ActorKind::Agent,
                },
            ],
            mentions: vec![],
            reply_to_author: None,
            speech_to_agent: true,
        };
        assert_eq!(resolve_addressees(&input), vec!["person-b".to_owned()]);
    }
}
