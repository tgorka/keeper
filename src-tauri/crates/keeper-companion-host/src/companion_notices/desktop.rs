//! Notices over the desktop's own service (`org.freedesktop.Notifications`),
//! whose press comes back: the `default` action, which is the notice itself
//! and no button. A desktop without actions shows the notice, and a press does
//! nothing.
//!
//! What a notice is called is the number of the service that showed it: one
//! started again counts anew, so a number is kept with the service it is of,
//! and neither a press nor a withdrawal reaches another's notice by it.
//!
//! A service that does not answer in time was asked all the same, and may show
//! the notice when it comes to it: its answer is waited for ([`Desktop::asked`])
//! and the notice is not sent a second time.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use futures_util::StreamExt as _;
use tokio::task::JoinSet;
use zbus::proxy::SignalStream;
use zbus::zvariant::Value;
use zbus::{Connection, Proxy};

use super::{Heard, Notice, Notifier};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// The action a press on the notice itself is.
const PRESS: &str = "default";
/// keeper's desktop entry, and the name of its icon.
const ENTRY: &str = "dev.tgorka.keeper";
/// How long the service may take: one that hangs holds up nothing else.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
/// How many presses are kept that came before the answer that names the
/// notice.
const EARLY_MOST: usize = 8;

/// A notice as the service names it: its number, and the service's own name on
/// the bus.
type Number = (u32, String);

/// The desktop's notices.
#[derive(Default)]
pub struct Desktop {
    /// The bus to speak on; the session's own when it names none.
    address: Option<String>,
    on: Option<On>,
    /// The notices that are there, by ticket.
    there: HashMap<u32, Number>,
    /// The notices the service has not answered for yet.
    asked: JoinSet<(u32, zbus::Result<Number>)>,
    /// Their tickets, and whether each was taken back meanwhile.
    late: HashMap<u32, bool>,
    /// Presses of numbers no ticket has yet.
    early: VecDeque<(Number, Option<String>)>,
    heard: VecDeque<Heard>,
    /// The leave to bring a window up that came last, and for which notice.
    token: Option<(Number, String)>,
}

/// The bus, once it was reached.
struct On {
    proxy: Proxy<'static>,
    /// Every signal of the service's, in their order: the leave to bring a
    /// window up comes before the press it is for.
    signals: SignalStream<'static>,
}

impl Desktop {
    /// On the bus at `address`: a test's.
    #[cfg(test)]
    pub(super) fn at(address: &str) -> Self {
        Self {
            address: Some(address.to_owned()),
            ..Self::default()
        }
    }

    async fn reach(address: Option<&str>) -> zbus::Result<On> {
        let connection = match address {
            Some(address) => zbus::connection::Builder::address(address)?.build().await?,
            None => Connection::session().await?,
        };
        let proxy = Proxy::new(&connection, SERVICE, PATH, SERVICE).await?;
        // Heard before anything is shown: no press is missed.
        let signals = proxy.receive_all_signals().await?;
        Ok(On { proxy, signals })
    }

    /// The service, and what it can do.
    async fn service(&mut self) -> zbus::Result<(Proxy<'static>, HashSet<String>)> {
        if self.on.is_none() {
            self.on = Some(Self::reach(self.address.as_deref()).await?);
        }
        let Some(on) = &self.on else {
            return Err(zbus::Error::InterfaceNotFound);
        };
        let can = on.proxy.call("GetCapabilities", &()).await;
        if matches!(can, Err(zbus::Error::InputOutput(_))) {
            // The bus went: it is reached anew the next time.
            self.on = None;
        }
        let can: Vec<String> = can?;
        let proxy = self.on.as_ref().map(|on| on.proxy.clone());
        let proxy = proxy.ok_or(zbus::Error::InterfaceNotFound)?;
        Ok((proxy, can.into_iter().collect()))
    }

    /// The service answered for the notice `ticket`: whether it shows it.
    fn answered(&mut self, ticket: u32, answer: zbus::Result<Number>) -> bool {
        let taken_back = self.late.remove(&ticket).unwrap_or(false);
        let Ok(number) = answer else {
            // The error may quote what was sent.
            tracing::debug!("companion: the desktop shows no notices");
            return false;
        };
        let pressed = self.early.iter().position(|(early, _)| *early == number);
        if let Some((_, token)) = pressed.and_then(|at| self.early.remove(at)) {
            self.heard.push_back(Heard::Pressed { ticket, token });
        }
        if taken_back {
            self.close(number);
        } else {
            self.there.insert(ticket, number);
        }
        true
    }

    /// Close a notice, without waiting for the service.
    fn close(&self, (id, service): Number) {
        let Some(on) = &self.on else { return };
        let connection = on.proxy.connection().clone();
        tokio::spawn(async move {
            // Sent to the very service that showed it: gone, nobody else hears it.
            let to = Some(service.as_str());
            let closed = connection.call_method(to, PATH, Some(SERVICE), "CloseNotification", &id);
            if !matches!(
                tokio::time::timeout(ANSWERS_WITHIN, closed).await,
                Ok(Ok(_))
            ) {
                tracing::debug!("companion: a notice was gone before it was taken back");
            }
        });
    }

    /// One signal of the service's.
    fn signal(&mut self, signal: &zbus::Message) {
        let header = signal.header();
        let (Some(member), Some(by)) = (header.member(), header.sender()) else {
            return;
        };
        let member = member.as_str();
        if !matches!(member, "ActivationToken" | "ActionInvoked") {
            return;
        }
        let Ok((id, what)) = signal.body().deserialize::<(u32, String)>() else {
            return;
        };
        let number = (id, by.to_string());
        if member == "ActivationToken" {
            self.token = Some((number, what));
            return;
        }
        if what != PRESS {
            return;
        }
        let token = self.token.take().filter(|(of, _)| *of == number);
        let token = token.map(|(_, token)| token);
        let there = self.there.iter().find(|(_, there)| **there == number);
        if let Some(ticket) = there.map(|(ticket, _)| *ticket) {
            self.heard.push_back(Heard::Pressed { ticket, token });
        } else if !self.late.is_empty() {
            self.early.push_back((number, token));
            if self.early.len() > EARLY_MOST {
                self.early.pop_front();
            }
        }
    }
}

/// Ask the service to show `notice`: the number it gave it.
async fn notify(
    proxy: Proxy<'static>,
    can: HashSet<String>,
    notice: Notice,
) -> zbus::Result<Number> {
    // Where a body may hold markup, a title that looks like some is text.
    let body = if can.contains("body-markup") {
        escaped(&notice.body)
    } else {
        notice.body
    };
    let actions: &[&str] = if can.contains("actions") {
        &[PRESS, "Open"]
    } else {
        &[]
    };
    let hints = HashMap::from([
        ("desktop-entry", Value::from(ENTRY)),
        ("urgency", Value::from(1_u8)),
    ]);
    let what = (
        "keeper",
        0_u32,
        ENTRY,
        &notice.title,
        &body,
        actions,
        hints,
        -1_i32,
    );
    let answer = proxy.call_method("Notify", &what).await?;
    let id = answer.body().deserialize()?;
    let header = answer.header();
    let service = header.sender().ok_or(zbus::Error::MissingField)?;
    Ok((id, service.to_string()))
}

impl Notifier for Desktop {
    async fn show(&mut self, ticket: u32, notice: &Notice) -> bool {
        // Nothing was asked for yet: one that does not answer here is asked
        // again another time.
        let service = tokio::time::timeout(ANSWERS_WITHIN, self.service()).await;
        let Ok(Ok((proxy, can))) = service else {
            tracing::debug!("companion: the desktop shows no notices, or does not answer");
            return false;
        };
        let waits = self.late.is_empty();
        self.late.insert(ticket, false);
        let shows = notify(proxy, can, notice.clone());
        self.asked.spawn(async move { (ticket, shows.await) });
        if !waits {
            // One before it is still waited for: so is this.
            return true;
        }
        match tokio::time::timeout(ANSWERS_WITHIN, self.asked.join_next()).await {
            Ok(Some(Ok((ticket, answer)))) => self.answered(ticket, answer),
            Ok(_) => {
                self.late.remove(&ticket);
                false
            }
            Err(_) => {
                tracing::debug!("companion: the desktop's notices are slow to answer");
                true
            }
        }
    }

    async fn withdraw(&mut self, ticket: u32) {
        if let Some(number) = self.there.remove(&ticket) {
            self.close(number);
        } else if let Some(taken_back) = self.late.get_mut(&ticket) {
            *taken_back = true;
        }
    }

    async fn heard(&mut self) -> Heard {
        loop {
            if let Some(heard) = self.heard.pop_front() {
                return heard;
            }
            let signals = self.on.as_mut().map(|on| &mut on.signals);
            let next = async {
                match signals {
                    Some(signals) => signals.next().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                Some(done) = self.asked.join_next() => {
                    if let Ok((ticket, answer)) = done {
                        if !self.answered(ticket, answer) {
                            return Heard::Lost(ticket);
                        }
                    }
                }
                signal = next => match signal {
                    Some(signal) => self.signal(&signal),
                    // The bus went.
                    None => self.on = None,
                },
            }
        }
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
