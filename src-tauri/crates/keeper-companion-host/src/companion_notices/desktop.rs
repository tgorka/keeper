//! Notices over the desktop's own service (`org.freedesktop.Notifications`),
//! whose press comes back: the `default` action, which is the notice itself
//! and no button. A desktop without actions shows the notice, and a press does
//! nothing.
//!
//! What a notice is called is the number of the service that showed it: one
//! started again counts anew, so a number is kept with the service it is of,
//! and neither a press nor a withdrawal reaches another's notice by it.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt as _;
use zbus::proxy::SignalStream;
use zbus::zvariant::Value;
use zbus::{Connection, Proxy};

use super::{Notice, Notifier};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// The action a press on the notice itself is.
const PRESS: &str = "default";
/// keeper's desktop entry, and the name of its icon.
const ENTRY: &str = "dev.tgorka.keeper";
/// How long the service may take: one that hangs holds up nothing else.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// The desktop's notices.
#[derive(Default)]
pub struct Desktop {
    /// The bus to speak on; the session's own when it names none.
    address: Option<String>,
    on: Option<On>,
    /// Which service showed the notice of this number.
    of: HashMap<u32, String>,
}

/// The bus, once it was reached.
struct On {
    proxy: Proxy<'static>,
    presses: SignalStream<'static>,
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
        let presses = proxy.receive_signal("ActionInvoked").await?;
        Ok(On { proxy, presses })
    }

    async fn proxy(&mut self) -> zbus::Result<Proxy<'static>> {
        if self.on.is_none() {
            self.on = Some(Self::reach(self.address.as_deref()).await?);
        }
        match &self.on {
            Some(on) => Ok(on.proxy.clone()),
            None => Err(zbus::Error::InterfaceNotFound),
        }
    }

    async fn notify(&mut self, notice: &Notice) -> zbus::Result<u32> {
        let proxy = self.proxy().await?;
        let can: Vec<String> = proxy.call("GetCapabilities", &()).await?;
        let can = |what: &str| can.iter().any(|one| one == what);
        // Where a body may hold markup, a title that looks like some is text.
        let body = if can("body-markup") {
            escaped(&notice.body)
        } else {
            notice.body.clone()
        };
        let actions: &[&str] = if can("actions") {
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
        if let Some(service) = answer.header().sender() {
            self.of.insert(id, service.to_string());
        }
        Ok(id)
    }

    async fn close(&mut self, id: u32) -> zbus::Result<()> {
        let Some(shown_by) = self.of.remove(&id) else {
            return Ok(());
        };
        let proxy = self.proxy().await?;
        // Sent to the very service that showed it: gone, nobody else hears it.
        let connection = proxy.connection();
        let to = Some(shown_by.as_str());
        connection
            .call_method(to, PATH, Some(SERVICE), "CloseNotification", &id)
            .await
            .map(drop)
    }
}

impl Notifier for Desktop {
    async fn show(&mut self, notice: &Notice) -> Option<u32> {
        let shown = tokio::time::timeout(ANSWERS_WITHIN, self.notify(notice)).await;
        match shown {
            Ok(Ok(id)) => return Some(id),
            // The error may quote what was sent.
            Ok(Err(_)) => tracing::debug!("companion: the desktop shows no notices"),
            Err(_) => tracing::debug!("companion: the desktop's notices do not answer"),
        }
        // A bus that went is reached anew the next time.
        self.on = None;
        None
    }

    async fn withdraw(&mut self, id: u32) {
        let closed = tokio::time::timeout(ANSWERS_WITHIN, self.close(id)).await;
        if !matches!(closed, Ok(Ok(()))) {
            tracing::debug!("companion: a notice was gone before it was taken back");
        }
    }

    async fn pressed(&mut self) -> u32 {
        loop {
            let Some(on) = &mut self.on else {
                return std::future::pending().await;
            };
            let Some(signal) = on.presses.next().await else {
                self.on = None;
                continue;
            };
            let Ok((id, action)) = signal.body().deserialize::<(u32, String)>() else {
                continue;
            };
            let header = signal.header();
            let by = header.sender().map(|by| by.as_str());
            if action == PRESS && by.is_some() && self.of.get(&id).map(String::as_str) == by {
                self.of.remove(&id);
                return id;
            }
        }
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
