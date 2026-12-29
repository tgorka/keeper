//! The `rooms` module of keeper's runtime: binds `keeper-rooms-api`'s
//! operations to one [`Rooms`] per held domain.
//!
//! Rooms of one domain never appear in another (INV-1): a domain with no
//! binding here answers `NOT_FOUND` (`not_held`) without naming the domain.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures_core::Stream;
use keeper_private::Door;
use keeper_rooms_api::{
    DomainTarget, RoomArchiveInput, RoomCreateInput, RoomFollowEvent, RoomFollowInput,
    RoomInviteInput, RoomLeaveInput, RoomMarkReadInput, RoomPageInput, RoomPresenceInput,
    RoomPreviewAddresseesInput, RoomReadInput, RoomRemoveMemberInput, RoomRenameInput,
    RoomSendInput, RoomsListInput, MODULE, OPERATIONS,
};
use keeper_runtime_api::{
    Bindings, BoxStream, CallContext, Caller, Contributions, ErrorCode, Manifest, Module, OpError,
    Read, Reply, Write,
};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::{link_state_word, Rooms, RoomsError};

/// One domain's rooms client on one agents server.
pub struct RoomsBinding {
    pub server: String,
    pub rooms: Arc<Rooms>,
}

/// The `rooms` runtime module.
pub struct RoomsModule {
    bindings: Arc<Vec<RoomsBinding>>,
    /// The same rooms for whoever is not the person: without those about a file
    /// that is marked private.
    lesser: Arc<Vec<RoomsBinding>>,
}

/// Sentence returned when a domain is not held on this device (never names it).
pub const NOT_HELD: &str = "This device holds no such domain.";

impl RoomsModule {
    #[must_use]
    pub fn new(bindings: Vec<RoomsBinding>) -> Self {
        Self {
            lesser: lesser(&bindings, &Door::unread()),
            bindings: Arc::new(bindings),
        }
    }

    /// The module with `door` between its rooms and whoever is not the person.
    #[must_use]
    pub fn behind(mut self, door: &Door) -> Self {
        self.lesser = lesser(&self.bindings, door);
        self
    }

    /// The rooms as `caller` reads them.
    fn read_by(&self) -> impl Fn(&Caller) -> Arc<Vec<RoomsBinding>> + Send + Sync + 'static {
        let (own, lesser) = (Arc::clone(&self.bindings), Arc::clone(&self.lesser));
        move |caller| Arc::clone(if caller.is_local() { &own } else { &lesser })
    }
}

fn lesser(bindings: &[RoomsBinding], door: &Door) -> Arc<Vec<RoomsBinding>> {
    let each = bindings.iter().map(|binding| {
        let source = door.source(&binding.server, binding.rooms.source());
        RoomsBinding {
            server: binding.server.clone(),
            rooms: Arc::new(Rooms::new(source)),
        }
    });
    Arc::new(each.collect())
}

fn not_held() -> OpError {
    OpError::new(ErrorCode::NotFound, "not_held", NOT_HELD)
}

fn internal(error: &impl std::fmt::Display) -> OpError {
    OpError::new(ErrorCode::Internal, "client.error", error.to_string())
}

fn op_error(error: RoomsError) -> OpError {
    match error {
        RoomsError::Invalid { code, sentence } => {
            OpError::new(ErrorCode::InvalidArgument, code, sentence)
        }
        RoomsError::NotFound => OpError::new(ErrorCode::NotFound, "not_found", error.to_string()),
        RoomsError::Refused { code, sentence } => OpError::new(ErrorCode::Refused, code, sentence),
        RoomsError::Offline => OpError::new(ErrorCode::Unavailable, "offline", error.to_string()),
        RoomsError::Replica(keeper_ports::ReplicaError::Remote { code, message, .. })
            if code == keeper_private::BEHIND =>
        {
            OpError::new(ErrorCode::Unavailable, code, message)
        }
        RoomsError::Replica(err) => {
            OpError::new(ErrorCode::Unavailable, "replica", err.to_string())
        }
    }
}

fn binding_of(bindings: &[RoomsBinding], target: &DomainTarget) -> Result<Arc<Rooms>, OpError> {
    bindings
        .iter()
        .find(|b| b.server == target.server && b.rooms.domain() == target.domain)
        .map(|b| Arc::clone(&b.rooms))
        .ok_or_else(not_held)
}

async fn blocking<T, F>(bindings: &Arc<Vec<RoomsBinding>>, f: F) -> Result<Value, OpError>
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&[RoomsBinding]) -> Result<T, OpError> + Send + 'static,
{
    let bindings = Arc::clone(bindings);
    let value = tokio::task::spawn_blocking(move || f(&bindings))
        .await
        .map_err(|e| internal(&e))??;
    serde_json::to_value(value).map_err(|e| internal(&e))
}

struct Channel(mpsc::Receiver<Reply>);

impl Stream for Channel {
    type Item = Reply;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn follow_stream(
    bindings: Arc<Vec<RoomsBinding>>,
    input: RoomFollowInput,
) -> BoxStream<'static, Reply> {
    let (tx, rx) = mpsc::channel::<Reply>(32);
    tokio::spawn(async move {
        let rooms = match binding_of(&bindings, &input.target) {
            Ok(rooms) => rooms,
            Err(err) => {
                let _ = tx.send(Err(err)).await;
                return;
            }
        };

        let mut watch = rooms.source().replica.watch();
        let initial_state = *watch.borrow_and_update();

        let check_removed = {
            let rooms = Arc::clone(&rooms);
            let room_id = input.room_id.clone();
            move || -> bool {
                let Some(ref id) = room_id else {
                    return false;
                };
                let _ = rooms.sync_windows(Rooms::now_ms());
                // What cannot be read now says nothing of them having left.
                rooms.is_member(id).is_ok_and(|is_member| !is_member)
            }
        };

        let emit = |state: keeper_ports::ReplicaState, removed: bool| -> Value {
            let event = RoomFollowEvent {
                kind: if removed { "removed" } else { "changed" }.to_owned(),
                domain: rooms.domain().to_owned(),
                room_id: input.room_id.clone(),
                removed,
                link_state: link_state_word(state.link).to_owned(),
                outbox: u32::try_from(state.outbox).unwrap_or(u32::MAX),
                rows_rev: state.rows,
                presence_rev: state.presence,
            };
            serde_json::to_value(event).unwrap_or(Value::Null)
        };

        let removed = tokio::task::spawn_blocking(check_removed.clone())
            .await
            .unwrap_or(false);
        if tx.send(Ok(emit(initial_state, removed))).await.is_err() || removed {
            return;
        }

        loop {
            tokio::select! {
                () = tx.closed() => return,
                changed = watch.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
            let state = *watch.borrow_and_update();
            let removed = tokio::task::spawn_blocking(check_removed.clone())
                .await
                .unwrap_or(false);
            if tx.send(Ok(emit(state, removed))).await.is_err() || removed {
                return;
            }
        }
    });
    Box::pin(Channel(rx))
}

impl Module for RoomsModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let read_by = self.read_by();
        bindings.read(
            "rooms.list",
            move |context: CallContext<Read>, input: RoomsListInput| {
                let held = read_by(context.caller());
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .list(
                                input.entry_id.as_deref(),
                                input.include_archived,
                                Rooms::now_ms(),
                            )
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let read_by = self.read_by();
        bindings.read(
            "rooms.read",
            move |context: CallContext<Read>, input: RoomReadInput| {
                let held = read_by(context.caller());
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .read(&input.room_id, input.limit, Rooms::now_ms())
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let read_by = self.read_by();
        bindings.read(
            "rooms.page",
            move |context: CallContext<Read>, input: RoomPageInput| {
                let held = read_by(context.caller());
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .page(
                                &input.room_id,
                                input.page_key.as_deref(),
                                input.before_ms,
                                input.before_id.as_deref(),
                                input.limit,
                                Rooms::now_ms(),
                            )
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let read_by = self.read_by();
        bindings.stream(
            "rooms.follow",
            move |context: CallContext<Read>, input: RoomFollowInput| {
                follow_stream(read_by(context.caller()), input)
            },
        );

        let read_by = self.read_by();
        bindings.read(
            "rooms.preview_addressees",
            move |context: CallContext<Read>, input: RoomPreviewAddresseesInput| {
                let held = read_by(context.caller());
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .preview_addressees(
                                &input.room_id,
                                &input.mentions,
                                input.reply_to_id.as_deref(),
                                input.speech_to_agent,
                            )
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.create",
            move |_: CallContext<Write>, input: RoomCreateInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms.create(&input, Rooms::now_ms()).map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.send",
            move |_: CallContext<Write>, input: RoomSendInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms.send(&input, Rooms::now_ms()).map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.rename",
            move |_: CallContext<Write>, input: RoomRenameInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .rename(
                                &input.room_id,
                                &input.title,
                                input.supersede_commit_id.as_deref(),
                            )
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.archive",
            move |_: CallContext<Write>, input: RoomArchiveInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .archive(
                                &input.room_id,
                                input.archived,
                                input.supersede_commit_id.as_deref(),
                                Rooms::now_ms(),
                            )
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.invite",
            move |_: CallContext<Write>, input: RoomInviteInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .invite(
                                &input.room_id,
                                &input.actors,
                                input.supersede_commit_id.as_deref(),
                            )
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.leave",
            move |_: CallContext<Write>, input: RoomLeaveInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .leave(&input.room_id, Rooms::now_ms())
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.remove_member",
            move |_: CallContext<Write>, input: RoomRemoveMemberInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .remove_member(&input.room_id, &input.actor_id, Rooms::now_ms())
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.mark_read",
            move |_: CallContext<Write>, input: RoomMarkReadInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .mark_read(&input.room_id, input.read_until_ms)
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );

        let held = Arc::clone(&self.bindings);
        bindings.write(
            "rooms.set_presence",
            move |_: CallContext<Write>, input: RoomPresenceInput| {
                let held = Arc::clone(&held);
                async move {
                    blocking(&held, move |b| {
                        let rooms = binding_of(b, &input.target)?;
                        rooms
                            .set_presence(&input.room_id, input.present)
                            .map_err(op_error)
                    })
                    .await
                }
            },
        );
    }
}
