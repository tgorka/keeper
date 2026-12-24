//! That there are logs of the person's devices, at the graph's levels (D-78, D-94): how many were sent into
//! their own domain, and how old they are. No more is said, for a program on the local socket hears it too: no
//! line of a log, no device's name, and nothing of a domain that is not theirs alone. The lines are for
//! keeper's own window.

use std::sync::Arc;

use keeper_graph_api::live::{counted, utc_minute, LivePart, LiveReads, LiveSaid};
use keeper_hq_client::logs::SentLogsVm;
use keeper_hq_client::Hq;

struct Live<R> {
    hq: Arc<Hq>,
    server: String,
    read: R,
}

/// The logs sent into the person's own domain on `server`, as `read` answers of a domain
/// ([`Hq::sent_logs`]).
#[must_use]
pub fn part(
    hq: Arc<Hq>,
    server: String,
    read: impl Fn(&str) -> Result<SentLogsVm, String> + Send + Sync + 'static,
) -> LivePart {
    LivePart {
        module: "logs",
        title: "Logs",
        reads: Arc::new(Live { hq, server, read }),
    }
}

impl<R> LiveReads for Live<R>
where
    R: Fn(&str) -> Result<SentLogsVm, String> + Send + Sync,
{
    fn stands_in(&self, server: &str, domain: &str) -> bool {
        self.server == server && self.hq.shows_logs(domain)
    }

    fn now(&self, _: &str, domain: &str) -> Result<LiveSaid, String> {
        said(&(self.read)(domain).map_err(|_| NOT_READ)?)
    }
}

const NOT_READ: &str = "which logs were sent is not known on this device now";

fn said(sent: &SentLogsVm) -> Result<LiveSaid, String> {
    let logs = sent.logs.as_ref().ok_or(NOT_READ)?;
    let when = |at_ms: Option<i64>| {
        let ms = at_ms.and_then(|ms| u64::try_from(ms).ok());
        ms.map_or("at a time not known".to_owned(), utc_minute)
    };
    // The newest is first.
    let Some(newest) = logs.first() else {
        return Ok(LiveSaid {
            brief: "none sent".to_owned(),
            sentence: "No device has sent its log into this drive.".to_owned(),
            lines: Vec::new(),
        });
    };
    let newest = when(newest.at_ms);
    let (count, are) = (
        counted(logs.len(), "device"),
        if logs.len() == 1 { "has" } else { "have" },
    );
    Ok(LiveSaid {
        brief: format!("{count}, newest {newest}"),
        sentence: format!(
            "{count} {are} sent a log into this drive, the newest {newest}. Only keeper's own window shows them."
        ),
        lines: logs
            .iter()
            .map(|log| format!("a log sent {}", when(log.at_ms)))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use keeper_hq_client::logs::SentLogVm;

    use super::*;

    fn log(device: &str, at_ms: Option<i64>) -> SentLogVm {
        SentLogVm {
            device_id: format!("id-{device}"),
            client_id: Some(format!("client-{device}")),
            name: Some(format!("name-{device}")),
            this_device: false,
            at_ms,
        }
    }

    fn told(logs: Option<Vec<SentLogVm>>) -> Result<LiveSaid, String> {
        said(&SentLogsVm { drive: true, logs })
    }

    /// E05-REQ-16: an agent reads it, so it is told that there is one and how old it is.
    #[test]
    fn it_says_that_there_are_logs_and_how_old_they_are() {
        let said = told(Some(vec![
            log("desk", Some(1_798_034_700_000)),
            log("phone", Some(1_735_689_600_000)),
            log("old", None),
        ]))
        .expect("known");
        assert_eq!(said.brief, "3 devices, newest 2026-12-23 14:05 UTC");
        assert_eq!(
            said.sentence,
            "3 devices have sent a log into this drive, the newest 2026-12-23 14:05 UTC. \
             Only keeper's own window shows them."
        );
        assert_eq!(
            said.lines,
            [
                "a log sent 2026-12-23 14:05 UTC",
                "a log sent 2025-01-01 00:00 UTC",
                "a log sent at a time not known",
            ]
        );
        let whole = format!("{said:?}");
        for one in ["id-", "client-", "name-"] {
            assert!(!whole.contains(one), "{whole}");
        }
    }

    #[test]
    fn one_and_none_and_not_known_are_three_things() {
        let one = told(Some(vec![log("desk", Some(0))])).expect("known");
        assert_eq!(one.brief, "1 device, newest 1970-01-01 00:00 UTC");
        assert!(
            one.sentence.starts_with("1 device has sent a log"),
            "{one:?}"
        );
        assert_eq!(told(Some(Vec::new())).expect("known").brief, "none sent");
        assert_eq!(told(None).expect_err("not known"), NOT_READ);
    }
}
