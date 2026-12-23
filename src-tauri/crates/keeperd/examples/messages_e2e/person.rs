//! A person with a keeper of their own: the real `AccountManager` over a data
//! folder of its own, called as the shell's commands call it, and what its views
//! draw as the page draws it.

use std::collections::HashMap;
use std::future::Future;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_core::account::rooms::{RoomActError, RoomPeopleVm};
use keeper_core::account::{AccountManager, Answers};
use keeper_core::error::CoreError;
use keeper_core::platform::Platform;
use keeper_core::send::MessageKind;
use keeper_core::vm::{
    BackupStatus, ConnectionStatus, HeldSendVm, InboxOp, InboxRoomVm, NotifyTarget, ThreadVm,
    TimelineBatch, TimelineItemVm, TimelineOp,
};
use keeper_core::{auth, registry};
use serde_json::{json, Value};

use crate::homeserver::{id_of, Homeserver};
use crate::world::{until, World};

/// What the operating system gives a person's keeper. The secret store outlives a
/// keeper that ends, as the system's does.
pub struct System {
    data: PathBuf,
    secrets: Mutex<HashMap<String, String>>,
}

impl Platform for System {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.data.clone())
    }
    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        let mut secrets = self.secrets.lock().expect("secrets");
        secrets.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok(self.secrets.lock().expect("secrets").get(key).cloned())
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.secrets.lock().expect("secrets").remove(key);
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), CoreError> {
        Err(CoreError::Unsupported("no browser here".to_owned()))
    }
    fn notify(&self, _: &str, _: &str, _: &NotifyTarget) -> Result<(), CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("no other program here".to_owned()))
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

/// A keeper that runs. Its state is not taken apart: a program that ends does not
/// either, and the databases in it want the threads that are gone by then.
struct Up {
    runtime: tokio::runtime::Runtime,
    manager: ManuallyDrop<AccountManager>,
}

pub struct Person {
    /// `@ana:example.org`
    pub id: String,
    /// What others see beside their messages.
    pub called: String,
    pub password: String,
    pub home: PathBuf,
    /// keeper's data folder in it, where `keeperd` finds it by itself.
    pub data: PathBuf,
    /// keeper's own id of the account.
    pub account: String,
    system: Arc<System>,
    up: Option<Up>,
    chats: Arc<Mutex<Vec<InboxRoomVm>>>,
    connection: Arc<Mutex<Option<ConnectionStatus>>>,
    backup: Arc<Mutex<Option<BackupStatus>>>,
}

impl Person {
    /// An account on `server`, and a computer without a keeper in it yet.
    pub fn new(world: &World, server: &Homeserver, name: &str, called: &str) -> Self {
        let password = format!("{name}-made-up-{}", std::process::id());
        server.register(name, &password, false);
        server.call(&id_of(name), called);
        let home = world.people.join(name);
        let data = home.join(".local/share/dev.tgorka.keeper");
        std::fs::create_dir_all(&data).expect("a folder");
        Self {
            id: id_of(name),
            called: called.to_owned(),
            password,
            home,
            system: Arc::new(System {
                data: data.clone(),
                secrets: Mutex::default(),
            }),
            data,
            account: String::new(),
            up: None,
            chats: Arc::default(),
            connection: Arc::default(),
            backup: Arc::default(),
        }
    }

    /// What [`Self::again`] needs to know of this person, whose keeper is closed.
    pub fn kept(&self) -> Value {
        let secrets = self.system.secrets.lock().expect("secrets");
        json!({
            "id": self.id, "called": self.called, "password": self.password,
            "home": self.home, "data": self.data, "account": self.account,
            "secrets": *secrets,
        })
    }

    /// The person [`Self::kept`] told of, at the same computer.
    pub fn again(kept: &Value) -> Self {
        let text = |field: &str| kept[field].as_str().expect("text").to_owned();
        let secrets = serde_json::from_value(kept["secrets"].clone()).expect("secrets");
        let data = PathBuf::from(text("data"));
        Self {
            id: text("id"),
            called: text("called"),
            password: text("password"),
            home: text("home").into(),
            system: Arc::new(System {
                data: data.clone(),
                secrets: Mutex::new(secrets),
            }),
            data,
            account: text("account"),
            up: None,
            chats: Arc::default(),
            connection: Arc::default(),
            backup: Arc::default(),
        }
    }

    pub fn platform(&self) -> Arc<dyn Platform> {
        self.system.clone()
    }

    /// The names of what the system keeps secret for this keeper.
    pub fn secrets(&self) -> Vec<String> {
        let secrets = self.system.secrets.lock().expect("secrets");
        secrets.keys().cloned().collect()
    }

    /// What the system keeps secret for this keeper.
    pub fn secret_values(&self) -> Vec<String> {
        let secrets = self.system.secrets.lock().expect("secrets");
        secrets.values().cloned().collect()
    }

    pub fn manager(&self) -> &AccountManager {
        &self.up.as_ref().expect("keeper runs").manager
    }

    /// Wait for `act` in this keeper's own threads.
    pub fn wait<T>(&self, act: impl Future<Output = T>) -> T {
        let up = self.up.as_ref().expect("keeper runs");
        up.runtime.block_on(async {
            let bounded = tokio::time::timeout(Duration::from_secs(120), act);
            bounded.await.expect("keeper answers within two minutes")
        })
    }

    /// Start keeper, with nothing of an account up yet.
    pub fn open_keeper(&mut self) {
        assert!(self.up.is_none(), "one keeper at a time");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("a runtime");
        let manager =
            runtime.block_on(async { AccountManager::new(self.system.as_ref(), &self.data) });
        self.up = Some(Up {
            runtime,
            manager: ManuallyDrop::new(manager),
        });
    }

    /// Sign in by password as the page does.
    pub fn sign_in(&mut self, address: &str, password: &str) -> Result<(), CoreError> {
        let name = self.id.trim_start_matches('@').split(':').next();
        let name = name.unwrap_or_default().to_owned();
        let platform = self.platform();
        let account = self.wait(auth::login_password(
            platform.as_ref(),
            address,
            &name,
            password,
        ))?;
        assert_eq!(
            account.user_id, self.id,
            "the server signed somebody else in"
        );
        self.account = account.account_id;
        Ok(())
    }

    /// Follow what keeper's main window follows from its start on: the lists of
    /// chats, the connection and the backup. That brings the account up.
    pub fn follow(&self) {
        self.chats.lock().expect("chats").clear();
        *self.connection.lock().expect("connection") = None;
        *self.backup.lock().expect("backup") = None;
        let (chats, platform) = (Arc::clone(&self.chats), self.platform());
        let none = || Box::new(|_| true);
        self.wait(self.manager().subscribe_inbox(
            &platform,
            Box::new(move |batch| {
                let mut chats = chats.lock().expect("chats");
                for op in batch.ops {
                    apply(&mut chats, op);
                }
                true
            }),
            none(),
            none(),
            none(),
            Box::new(|_| true),
            Box::new(|_| true),
        ))
        .expect("the list of chats");
        let connection = Arc::clone(&self.connection);
        self.wait(self.manager().subscribe_connection_status(
            &platform,
            &self.account,
            Box::new(move |batch| {
                *connection.lock().expect("connection") = Some(batch.status);
                true
            }),
        ))
        .expect("the connection");
        let backup = Arc::clone(&self.backup);
        self.wait(self.manager().subscribe_backup_status(
            &platform,
            &self.account,
            Box::new(move |status| {
                *backup.lock().expect("backup") = Some(status);
                true
            }),
        ))
        .expect("the backup");
    }

    /// [`Self::follow`], and wait until the server is reached.
    #[track_caller]
    pub fn go_online(&self) -> Duration {
        self.follow();
        self.until_online()
    }

    #[track_caller]
    pub fn until_online(&self) -> Duration {
        let what = format!("{} is online", self.id);
        let online = || {
            let now = *self.connection.lock().expect("connection");
            (now == Some(ConnectionStatus::Online)).then_some(())
        };
        until(&what, online, || {
            format!("{:?}", self.connection.lock().expect("connection"))
        })
        .1
    }

    pub fn backup(&self) -> Option<BackupStatus> {
        *self.backup.lock().expect("backup")
    }

    /// Close keeper as its Quit does.
    pub fn quit(&mut self) {
        self.wait(self.manager().shutdown_all());
        self.end();
    }

    /// End keeper at once, as a crash or the machine's power does: nobody is told
    /// and nothing is put away.
    pub fn end(&mut self) {
        let up = self.up.take().expect("keeper runs");
        up.runtime.shutdown_timeout(Duration::from_secs(20));
    }

    /// The chats keeper lists now.
    pub fn chats(&self) -> Vec<InboxRoomVm> {
        self.chats.lock().expect("chats").clone()
    }

    /// The chat keeper lists for `room`, once `fits`.
    #[track_caller]
    pub fn chat(
        &self,
        what: &str,
        room: &str,
        fits: impl Fn(&InboxRoomVm) -> bool,
    ) -> (InboxRoomVm, Duration) {
        let look = || {
            let chats = self.chats();
            chats
                .into_iter()
                .find(|chat| chat.room_id == room && fits(chat))
        };
        until(what, look, || format!("{:#?}", self.chats()))
    }

    /// Wait until keeper lists no chat for `room`.
    #[track_caller]
    pub fn no_chat(&self, what: &str, room: &str) -> Duration {
        let look = || {
            let chats = self.chats();
            chats.iter().all(|chat| chat.room_id != room).then_some(())
        };
        until(what, look, || format!("{:#?}", self.chats())).1
    }

    /// Open `room`, as its chat does.
    #[track_caller]
    pub fn open(&self, room: &str) -> View {
        let drawn: Arc<Mutex<Vec<TimelineBatch>>> = Arc::default();
        let id = self
            .wait(self.manager().subscribe_timeline(
                &self.platform(),
                &self.account,
                room,
                View::sink(&drawn),
            ))
            .unwrap_or_else(|error| panic!("{} cannot open the room: {error}", self.id));
        View {
            id,
            room: room.to_owned(),
            whose: self.id.clone(),
            drawn,
        }
    }

    /// Open the thread of the message `view` draws under `key`.
    #[track_caller]
    pub fn open_thread(&self, view: &View, key: &str) -> View {
        let drawn: Arc<Mutex<Vec<TimelineBatch>>> = Arc::default();
        let id = self
            .wait(self.manager().subscribe_thread(
                &self.platform(),
                &self.account,
                &view.room,
                view.id,
                key,
                View::sink(&drawn),
            ))
            .unwrap_or_else(|error| panic!("{} cannot open the thread: {error}", self.id));
        View {
            id,
            room: view.room.clone(),
            whose: self.id.clone(),
            drawn,
        }
    }

    /// Scroll `view` up to where its room begins, page by page as the page does.
    #[track_caller]
    pub fn scroll_up(&self, view: &View) {
        let manager = self.manager();
        let page = || manager.paginate_backwards(&self.account, &view.room, view.id, 40);
        let begins = || self.wait(page()).expect("older messages").then_some(());
        until("the beginning of the room", begins, || {
            format!("{:#?}", view.lines())
        });
    }

    pub fn close(&self, view: View) {
        self.wait(self.manager().unsubscribe_timeline(&self.account, view.id));
    }

    /// Send `said` from `view`'s composer.
    #[track_caller]
    pub fn say(&self, view: &View, said: &str) {
        self.wait(self.manager().send_text(
            &self.platform(),
            &self.account,
            &view.room,
            view.id,
            said,
            MessageKind::Text,
            said,
        ))
        .unwrap_or_else(|error| panic!("{} could not say it: {error}", self.id));
    }

    /// Send `said` from `view`'s composer as a reply to the message it draws under
    /// `key`.
    #[track_caller]
    pub fn reply(&self, view: &View, key: &str, said: &str) {
        self.wait(self.manager().send_reply(
            &self.platform(),
            &self.account,
            &view.room,
            view.id,
            key,
            said,
        ))
        .unwrap_or_else(|error| panic!("{} could not reply: {error}", self.id));
    }

    /// Send a file from `view`'s composer, under a reply to `answers` when one is
    /// named.
    #[track_caller]
    pub fn attach(&self, view: &View, name: &str, held: &str, answers: Option<&str>) {
        self.wait(self.manager().send_attachment_bytes(
            &self.platform(),
            &self.account,
            &view.room,
            view.id,
            held.as_bytes().to_vec(),
            name,
            "text/plain",
            None,
            answers.map(Answers::Key),
        ))
        .unwrap_or_else(|error| panic!("{} could not attach it: {error}", self.id));
    }

    #[track_caller]
    pub fn edit(&self, view: &View, key: &str, said: &str) {
        self.wait(
            self.manager()
                .edit_message(&self.account, &view.room, view.id, key, said),
        )
        .unwrap_or_else(|error| panic!("{} could not edit it: {error}", self.id));
    }

    #[track_caller]
    pub fn delete(&self, view: &View, key: &str) {
        self.wait(
            self.manager()
                .redact_message(&self.account, &view.room, view.id, key, None),
        )
        .unwrap_or_else(|error| panic!("{} could not delete it: {error}", self.id));
    }

    /// The details of `room`: its people and what this person may change there. With
    /// `ask` the server is asked for whoever this device does not know.
    #[track_caller]
    pub fn people(&self, room: &str, ask: bool) -> RoomPeopleVm {
        self.wait(self.manager().room_people(&self.account, room, None, ask))
            .unwrap_or_else(|error| panic!("{} cannot read the details: {error}", self.id))
    }

    /// Each act the details of a room can offer, asked for all the same: inviting
    /// `guest`, removing `member`, another name, another topic.
    pub fn every_act(
        &self,
        room: &str,
        guest: &str,
        member: &str,
    ) -> [(&'static str, Result<(), RoomActError>); 4] {
        let (manager, account) = (self.manager(), &self.account);
        [
            (
                "an invitation",
                self.wait(manager.room_invite(account, room, guest)),
            ),
            (
                "a removal",
                self.wait(manager.remove_person(account, room, member)),
            ),
            (
                "a new name",
                self.wait(manager.rename_room(account, room, "mine")),
            ),
            (
                "a topic",
                self.wait(manager.room_set_topic(account, room, "mine")),
            ),
        ]
    }

    /// Sync this account once as a client that keeps the same store and never asked
    /// for a bridge's state: what an older keeper left behind.
    pub fn sync_as_before(&self, address: &str) {
        let sdk = self.data.join("accounts").join(&self.account).join("sdk");
        let session = self
            .platform()
            .keychain_get(&auth::session_keychain_key(&self.account));
        let session = session.expect("secrets").expect("a session");
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        runtime.block_on(async {
            let client = matrix_sdk::Client::builder()
                .homeserver_url(address)
                .sqlite_store(&sdk, None)
                .build()
                .await
                .expect("a client");
            let session = auth::StoredSession::from_json(&session).expect("a session");
            session.restore_into(&client).await.expect("signed in");
            let settings = matrix_sdk::config::SyncSettings::default().timeout(Duration::ZERO);
            client.sync_once(settings).await.expect("a sync");
        });
    }

    /// For how many seconds keeper holds what is sent, for Undo.
    pub fn holds_for(&self, seconds: u16) {
        registry::set_undo_send_window(&self.data, seconds).expect("the setting");
    }

    /// What `room`'s composer shows as held, as the page asks for it when the room
    /// opens.
    pub fn held(&self, room: &str) -> Vec<HeldSendVm> {
        let shown: Arc<Mutex<Option<Vec<HeldSendVm>>>> = Arc::default();
        let sink = Arc::clone(&shown);
        let subscription = self
            .wait(self.manager().subscribe_outbox(
                &self.platform(),
                &self.account,
                room,
                Box::new(move |outbox| {
                    *sink.lock().expect("held") = Some(outbox.rows);
                    true
                }),
            ))
            .expect("what is held");
        let look = || shown.lock().expect("held").clone();
        let (rows, _) = until("what is held", look, || "nothing was said".to_owned());
        self.wait(
            self.manager()
                .unsubscribe_outbox(&self.account, subscription),
        );
        rows
    }
}

fn apply(chats: &mut Vec<InboxRoomVm>, op: InboxOp) {
    match op {
        InboxOp::Reset { rooms } => *chats = rooms,
        InboxOp::Append { rooms } => chats.extend(rooms),
        InboxOp::Clear => chats.clear(),
        InboxOp::Insert { index, room } => chats.insert(index as usize, room),
        InboxOp::Set { index, room } => chats[index as usize] = room,
        InboxOp::Remove { index } => {
            chats.remove(index as usize);
        }
    }
}

/// An open view of a room or of one of its threads.
pub struct View {
    pub id: u64,
    pub room: String,
    whose: String,
    drawn: Arc<Mutex<Vec<TimelineBatch>>>,
}

impl View {
    fn sink(
        drawn: &Arc<Mutex<Vec<TimelineBatch>>>,
    ) -> Box<dyn Fn(TimelineBatch) -> bool + Send + Sync> {
        let drawn = Arc::clone(drawn);
        Box::new(move |batch| {
            drawn.lock().expect("drawn").push(batch);
            true
        })
    }

    /// Everything the view draws now, as the page's store has it.
    pub fn items(&self) -> Vec<TimelineItemVm> {
        let mut items: Vec<TimelineItemVm> = Vec::new();
        for batch in self.drawn.lock().expect("drawn").iter() {
            for op in &batch.ops {
                match op.clone() {
                    TimelineOp::Reset { items: all } => items = all,
                    TimelineOp::Append { items: more } => items.extend(more),
                    TimelineOp::Clear => items.clear(),
                    TimelineOp::PushFront { item } => items.insert(0, item),
                    TimelineOp::PushBack { item } => items.push(item),
                    TimelineOp::PopFront => drop(items.remove(0)),
                    TimelineOp::PopBack => drop(items.pop()),
                    TimelineOp::Insert { index, item } => items.insert(index as usize, item),
                    TimelineOp::Set { index, item } => items[index as usize] = item,
                    TimelineOp::Remove { index } => drop(items.remove(index as usize)),
                    TimelineOp::Truncate { length } => items.truncate(length as usize),
                }
            }
        }
        items
    }

    /// The messages, a line each: whose, what they say and what became of them.
    pub fn lines(&self) -> Vec<String> {
        let line = |item: &TimelineItemVm| match item {
            TimelineItemVm::Message {
                sender,
                body,
                is_edited,
                thread,
                send_state,
                media,
                ..
            } => {
                let mut line = format!("{sender}: {body}");
                if media.is_some() {
                    line.push_str(" [a file]");
                }
                if *is_edited {
                    line.push_str(" [edited]");
                }
                match thread.as_deref() {
                    Some(ThreadVm::Begins { answers, .. }) => {
                        line.push_str(&format!(" [{answers} answers]"));
                    }
                    Some(ThreadVm::Answer { .. }) => line.push_str(" [in a thread]"),
                    None => {}
                }
                if let Some(state) = send_state {
                    line.push_str(&format!(" [{state:?}]"));
                }
                Some(line)
            }
            TimelineItemVm::Redacted { sender, .. } => Some(format!("{sender}: deleted")),
            TimelineItemVm::Utd { sender, .. } => Some(format!("{sender}: cannot be read")),
            TimelineItemVm::Other { .. } => None,
        };
        self.items().iter().filter_map(line).collect()
    }

    /// The first thing `look` finds in the view.
    #[track_caller]
    pub fn until<T>(
        &self,
        what: &str,
        mut look: impl FnMut(&[TimelineItemVm]) -> Option<T>,
    ) -> (T, Duration) {
        let what = format!("{}: {what}", self.whose);
        until(
            &what,
            || look(&self.items()),
            || format!("{:#?}", self.lines()),
        )
    }

    /// The key of the message that says `body`, once the view draws it and the
    /// server has it.
    #[track_caller]
    pub fn key(&self, body: &str) -> String {
        self.shows(body).0
    }

    /// [`Self::key`], and how long that took.
    #[track_caller]
    pub fn shows(&self, body: &str) -> (String, Duration) {
        self.until(&format!("a message {body:?}"), |items| {
            items.iter().find_map(|item| match item {
                TimelineItemVm::Message {
                    key,
                    body: said,
                    send_state: None | Some(keeper_core::vm::SendState::Sent),
                    ..
                } if said == body => Some(key.clone()),
                _ => None,
            })
        })
    }

    /// Wait until a sync has brought `body` back, so that it has its place in what this
    /// device keeps of the room.
    ///
    /// Whoever closes keeper before that may miss the message here for good: the SDK keeps
    /// how far the sync came, and hands the events to its cache on another task, which the
    /// end cuts off (matrix-sdk 0.19.1 and 0.20.1). The server has it, and other devices.
    /// That is a fault to mend at keeper's end, and no part of what this run is about.
    #[track_caller]
    pub fn settles(&self, body: &str) {
        self.until(&format!("{body:?} has its place"), |items| {
            items.iter().find_map(|item| match item {
                TimelineItemVm::Message {
                    body: said,
                    send_state: None,
                    ..
                } if said == body => Some(()),
                _ => None,
            })
        });
    }

    /// Wait until no message here says `body`.
    #[track_caller]
    pub fn no_more(&self, body: &str) -> Duration {
        let says = |item: &TimelineItemVm| matches!(item, TimelineItemVm::Message { body: said, .. } if said == body);
        let gone = |items: &[TimelineItemVm]| (!items.iter().any(says)).then_some(());
        self.until(&format!("no message {body:?} any more"), gone).1
    }

    /// What the message that says `body` is to a thread.
    #[track_caller]
    pub fn thread_of(&self, body: &str) -> Option<ThreadVm> {
        self.key(body);
        self.items().into_iter().find_map(|item| match item {
            TimelineItemVm::Message {
                body: said, thread, ..
            } if said == body => Some(thread.map(|thread| *thread)),
            _ => None,
        })?
    }
}
