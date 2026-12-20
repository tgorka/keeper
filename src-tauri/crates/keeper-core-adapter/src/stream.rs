//! A handler's stream fed by a task: the receiving half of a channel.

use std::pin::Pin;
use std::task::{Context, Poll};

use keeper_runtime_api::Reply;
use tokio::sync::mpsc;

/// Events a task sends, as a stream. Dropping it closes the channel, which
/// the task sees (`Sender::closed`) and ends on.
pub(crate) struct Channel(pub mpsc::Receiver<Reply>);

impl futures_core::Stream for Channel {
    type Item = Reply;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Reply>> {
        self.0.poll_recv(cx)
    }
}
