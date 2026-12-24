//! Bounds what callers can have in progress, and knows when nobody needs the daemon any more.

use event_listener::Event;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};
use zbus::{
    Connection,
    fdo::DBusProxy,
    names::{OwnedUniqueName, UniqueName},
};

/// Larger messages are refused unread.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// Memory that the calls of one user may tie up. As every call counts for at least [`MIN_COST`],
/// this limits their number too. Per user, so that nobody can lock out somebody else.
const MAX_COST: usize = 64 * 1024 * 1024;
const MIN_COST: usize = 1024 * 1024;

/// How many connections to remember.
const MAX_CONNECTIONS: usize = 1000;

pub struct Calls {
    system: Connection,
    /// Whose connection it is. This never changes, and the bus does not use a name again.
    connections: RefCell<HashMap<OwnedUniqueName, u32>>,
    /// Cost of the calls in progress by user.
    users: RefCell<HashMap<u32, usize>>,
    last: Cell<Instant>,
    finished: Event,
}

/// A call in progress.
pub struct Ticket {
    calls: Rc<Calls>,
    pub uid: u32,
    cost: Cell<usize>,
}

impl Calls {
    pub fn new(system: &Connection) -> Rc<Self> {
        Rc::new(Self {
            system: system.clone(),
            connections: RefCell::default(),
            users: RefCell::default(),
            last: Cell::new(Instant::now()),
            finished: Event::new(),
        })
    }

    /// The user behind a connection. Fails when it is gone.
    pub async fn user(&self, connection: &UniqueName<'_>) -> zbus::Result<u32> {
        if let Some(uid) = self.connections.borrow().get(connection.as_str()) {
            return Ok(*uid);
        }
        let bus = DBusProxy::new(&self.system).await?;
        let uid = bus.get_connection_unix_user(connection.clone().into()).await?;
        let mut connections = self.connections.borrow_mut();
        if connections.len() >= MAX_CONNECTIONS {
            connections.clear();
        }
        connections.insert(connection.to_owned().into(), uid);
        Ok(uid)
    }

    /// `None` when the user has too much in progress.
    pub fn admit(self: &Rc<Self>, uid: u32, message: usize) -> Option<Ticket> {
        self.last.set(Instant::now());
        let ticket = Ticket { calls: self.clone(), uid, cost: Cell::new(0) };
        // The message, its unpacked arguments, and what is made of them.
        ticket.charge((3 * message).max(MIN_COST)).then_some(ticket)
    }

    /// Returns after there were no calls for `period`.
    pub async fn idle(&self, period: Duration) {
        loop {
            let since = if self.busy() { Instant::now() } else { self.last.get() };
            let left = period.saturating_sub(since.elapsed());
            if left.is_zero() {
                return;
            }
            async_io::Timer::after(left).await;
        }
    }

    /// Returns when no call is in progress.
    pub async fn finished(&self) {
        while self.busy() {
            // Single-threaded: nothing can finish between the check and `listen`.
            self.finished.listen().await;
        }
    }

    fn busy(&self) -> bool {
        !self.users.borrow().is_empty()
    }
}

impl Ticket {
    /// Counts memory that the call needs. False when the user has too much in progress.
    pub fn charge(&self, bytes: usize) -> bool {
        let mut users = self.calls.users.borrow_mut();
        let total = users.get(&self.uid).copied().unwrap_or(0) + bytes;
        if total > MAX_COST {
            return false;
        }
        users.insert(self.uid, total);
        self.cost.set(self.cost.get() + bytes);
        true
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut users = self.calls.users.borrow_mut();
        if let Some(total) = users.get_mut(&self.uid) {
            *total -= self.cost.get();
            if *total == 0 {
                users.remove(&self.uid);
            }
        }
        self.calls.last.set(Instant::now());
        self.calls.finished.notify(usize::MAX);
    }
}
