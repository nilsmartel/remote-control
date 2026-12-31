use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

/// Something that happened with a phone.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Remote {
    /// The phone joined, or came back after [`Remote::Disconnected`] with the same ID.
    Connected(RemoteId),
    /// The connection was lost. The phone may come back.
    ///
    /// Reset this phone's input here. A "released" message will not arrive.
    Disconnected(RemoteId),
    /// The phone did not come back within [`Config::leave_timeout`](crate::Config::leave_timeout).
    /// Final: the ID is never reused.
    Left(RemoteId),
    /// The phone called `RemoteControl.sendData`.
    Event(RemoteId, String),
}

/// Tells phones apart. A counter starting at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemoteId(u64);

impl fmt::Display for RemoteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Close code for a socket replaced by a newer connection of the same session.
pub(crate) const CLOSE_REPLACED: u16 = 4001;
/// Close code for a bad token or hello.
pub(crate) const CLOSE_REJECTED: u16 = 4003;

struct Session {
    id: RemoteId,
    generation: u64,
    connected: bool,
    close: Option<oneshot::Sender<u16>>,
}

struct State {
    next_id: u64,
    sessions: HashMap<String, Session>,
    events: mpsc::UnboundedSender<Remote>,
}

/// Holds every session. State changes and the events describing them happen
/// under one lock, so events come out in the order the changes were made.
pub(crate) struct Sessions {
    state: Mutex<State>,
    leave_timeout: Duration,
}

/// An accepted connection. Only valid while `generation` matches.
pub(crate) struct Accepted {
    pub token: String,
    pub generation: u64,
    /// Receives a close code when a newer connection replaces this one.
    pub close: oneshot::Receiver<u16>,
}

impl Sessions {
    pub fn new(events: mpsc::UnboundedSender<Remote>, leave_timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                next_id: 1,
                sessions: HashMap::new(),
                events,
            }),
            leave_timeout,
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Every change is completed before the lock is released, so a
        // poisoned state is still consistent.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Accepts a connection, resuming `session` if it is known.
    pub fn connect(&self, session: Option<&str>) -> Accepted {
        let (close_tx, close_rx) = oneshot::channel();
        let mut state = self.lock();
        let state = &mut *state;
        let token = match session.filter(|s| state.sessions.contains_key(*s)) {
            Some(token) => token.to_owned(),
            None => {
                let token = random_token();
                let id = RemoteId(state.next_id);
                state.next_id += 1;
                state.sessions.insert(
                    token.clone(),
                    Session {
                        id,
                        generation: 0,
                        connected: false,
                        close: None,
                    },
                );
                token
            }
        };
        let s = state.sessions.get_mut(&token).expect("inserted above");
        s.generation += 1;
        if s.connected {
            if let Some(close) = s.close.take() {
                let _ = close.send(CLOSE_REPLACED);
            }
            let _ = state.events.send(Remote::Disconnected(s.id));
        }
        s.connected = true;
        s.close = Some(close_tx);
        let _ = state.events.send(Remote::Connected(s.id));
        Accepted {
            generation: s.generation,
            token,
            close: close_rx,
        }
    }

    /// Passes on a message, if the connection is still current.
    pub fn event(&self, token: &str, generation: u64, data: String) {
        let state = self.lock();
        if let Some(s) = state.sessions.get(token)
            && s.generation == generation
            && s.connected
        {
            let _ = state.events.send(Remote::Event(s.id, data));
        }
    }

    /// Marks the connection as lost, if it is still current, and starts the
    /// leave timer. Must be called inside the server's runtime.
    pub fn disconnect(self: &Arc<Self>, token: &str, generation: u64) {
        {
            let mut state = self.lock();
            let state = &mut *state;
            let Some(s) = state.sessions.get_mut(token) else {
                return;
            };
            if s.generation != generation || !s.connected {
                return;
            }
            s.connected = false;
            s.close = None;
            let _ = state.events.send(Remote::Disconnected(s.id));
        }
        let sessions = Arc::clone(self);
        let token = token.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(sessions.leave_timeout).await;
            sessions.leave(&token, generation);
        });
    }

    fn leave(&self, token: &str, generation: u64) {
        let mut state = self.lock();
        let state = &mut *state;
        if let Some(s) = state.sessions.get(token)
            && s.generation == generation
            && !s.connected
        {
            let id = s.id;
            state.sessions.remove(token);
            let _ = state.events.send(Remote::Left(id));
        }
    }
}

/// 128 bits from the OS random generator, hex encoded.
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random generator is available");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Arc<Sessions>, mpsc::UnboundedReceiver<Remote>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Sessions::new(tx, Duration::from_millis(10)), rx)
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Remote>) -> Vec<Remote> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn replacing_a_connection_closes_the_old_one() {
        let (sessions, mut rx) = setup();
        let mut first = sessions.connect(None);
        let second = sessions.connect(Some(&first.token));
        assert_eq!(first.close.try_recv(), Ok(CLOSE_REPLACED));

        // The old socket can no longer send or disconnect.
        sessions.event(&first.token, first.generation, "old".into());
        sessions.event(&second.token, second.generation, "new".into());
        let id = RemoteId(1);
        assert_eq!(
            drain(&mut rx),
            [
                Remote::Connected(id),
                Remote::Disconnected(id),
                Remote::Connected(id),
                Remote::Event(id, "new".into()),
            ]
        );
    }

    #[test]
    fn unknown_sessions_get_new_ids() {
        let (sessions, mut rx) = setup();
        sessions.connect(None);
        sessions.connect(Some("unknown"));
        assert_eq!(
            drain(&mut rx),
            [
                Remote::Connected(RemoteId(1)),
                Remote::Connected(RemoteId(2))
            ]
        );
    }

    #[test]
    fn tokens_are_128_bit_hex() {
        let token = random_token();
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(token, random_token());
    }
}
