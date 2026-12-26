//! What leaves the process beside the line: nothing of a key (INV-3), and no
//! dump (AD-17).

use std::io::Write;
use std::sync::{Arc, Mutex};

use rustix::process::{dumpable_behavior, getrlimit, DumpableBehavior, Resource};

use keeper_vault::KeyName;

use super::Device;
use crate::holder::Refusal;
use crate::line::{Answer, Ask, Tell, Told};
use crate::LineError;

/// Everything that is logged, at every level.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Each way four bytes in a row could be written.
fn ways(part: &[u8]) -> [String; 3] {
    let hex: String = part.iter().map(|byte| format!("{byte:02x}")).collect();
    let numbers: Vec<_> = part.iter().map(|byte| byte.to_string()).collect();
    let spelled = String::from_utf8_lossy(part).into_owned();
    [hex, numbers.join(", "), spelled]
}

#[tokio::test]
async fn no_key_is_logged_or_said_in_an_error() {
    let log = Log::default();
    let writes = log.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writes.clone())
            .with_ansi(false)
            .finish(),
    );
    let device = Device::new();
    let vault = device.unlock();
    let database = vault.single(&KeyName::Database).unwrap();
    let root = vault.hand_over();
    let secrets = [*root.expose(), *database.expose()];
    let mut said = String::new();
    // A key that is cut or turned on the way.
    for ask in [Ask::Open(root).frame(), Tell::Key(database).frame()] {
        for cut in [ask.len() - 1, ask.len()] {
            let body = zeroize::Zeroizing::new(ask[5..cut].to_vec());
            for kind in 0..=20 {
                if let Err(error) = Told::read(kind, body.clone()) {
                    said += &format!("{error} {error:?}\n");
                }
            }
            if let Err(error) = Answer::Key(body).key(KeyName::Journal) {
                said += &format!("{error} {error:?}\n");
            }
        }
    }
    said += &format!("{:?}", LineError::from(Refusal::KeyRefused));
    said += &String::from_utf8_lossy(&log.0.lock().unwrap());
    for secret in secrets {
        for part in secret.chunks(4) {
            for way in ways(part) {
                assert!(!said.contains(&way), "{way:?} in {said}");
            }
        }
    }
}

/// nextest runs each test in a process of its own.
#[test]
fn it_leaves_no_dumps() {
    crate::leave_no_dumps().unwrap();
    let core = getrlimit(Resource::Core);
    assert_eq!((core.current, core.maximum), (Some(0), Some(0)));
    assert_eq!(dumpable_behavior().unwrap(), DumpableBehavior::NotDumpable);
    // Another program it starts cannot raise the limit again.
    let raised = std::process::Command::new("sh")
        .args(["-c", "ulimit -c unlimited 2>/dev/null; ulimit -c"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&raised.stdout).trim(), "0");
}
