//! `companion.connect` and `companion.disconnect` (`decide`, CO/AD-5):
//! keeper's credential, taken and given back. The window's web data is the
//! shell's to remove, once `companion.disconnect` has answered.

use keeper_companion_api::{CompanionReason, CompanionStatusVm};

use crate::status::{status, PROTOCOL};
use crate::{Companion, Connection, Fault};

/// `companion.connect`: find the server, then take a credential from it.
pub async fn connect(companion: &Companion) -> Result<CompanionStatusVm, Fault> {
    let _gate = companion.access_gate.lock().await;
    let facts = companion.probe().await?;
    if facts.protocol != PROTOCOL {
        companion
            .neighbours()
            .fence_and_clear(CompanionReason::WrongVersion);
        companion.bump_connection_generation();
        return Err(Fault::Unavailable(CompanionReason::WrongVersion));
    }
    let refusal_seq_before = companion.neighbours().refusal_seq();
    companion.ask(|server| server.issue()).await?;
    companion.bump_connection_generation();
    companion
        .neighbours()
        .unfence_if_unchanged(refusal_seq_before);
    companion.notices().connection_is(Connection::Connected);
    Ok(status(companion).await)
}

/// `companion.disconnect`: end the companion window's session and keeper's two.
/// Each is asked whatever the others answer, and none is held here after it; what
/// could not be told to the server is the answer.
pub async fn disconnect(companion: &Companion) -> Result<CompanionStatusVm, Fault> {
    let _gate = companion.access_gate.lock().await;
    companion.server().map_err(Fault::Unavailable)?;
    let _hold = companion
        .neighbours()
        .hold_fence_and_clear(CompanionReason::NotConnected);
    companion.bump_connection_generation();
    let window = companion.ask(|server| server.window_revoke()).await;
    // Before keeper's first, which it is never used without.
    let list = companion.ask(|server| server.revoke_list()).await;
    let own = companion.ask(|server| server.revoke()).await;
    companion.index().linked().forget();
    companion.bump_connection_generation();
    // A switch turned off meanwhile dropped the question: whether keeper still
    // holds its credential is then to be asked again.
    let dropped = own == Err(Fault::Unavailable(CompanionReason::Off));
    companion.notices().connection_is(if dropped {
        Connection::Unsaid
    } else {
        Connection::Disconnected
    });
    own.and(list).and(window)?;
    Ok(status(companion).await)
}
