//! **Shuffle a show or a season**: the item menu's Shuffle row (a show card off the deck, a season
//! tab) or the show page's own Shuffle disc beside the round actions, one press that plays every episode under the container in an order the
//! SERVER shuffles.
//!
//! The press needs one server answer before anything can play: the shuffled PlayQueue, whose
//! selected row is the episode to start (the server picks it, as it picks the order). That answer is
//! asked for here, OFF the frame thread, on one small worker per press
//! (`Client::create_shuffled_play_queue`, the only `shuffle=1` request in the app), and lands in a
//! [`Ticket`] the press's [`MenuPlayAwait`](super::input::MenuPlayAwait) polls each frame: the same
//! wait a show card's Play uses for its page, so its deadline, its supersession by any other press,
//! "the player is already up" and the engine door are the shared ones (`input::menu_play_tick`).
//! The landing plays the queue's selected row through `playback::play_shuffled`; a press whose
//! queue never comes (no server, a refused POST, a server that answers the show's own row) lands on
//! the show's page, as a card's Play does when its page fails to load.
//!
//! Nothing here reads or writes a resume point or the deck: each episode reports its own progress
//! through the ordinary timeline, and Play/Resume on the show stays the server's on-deck episode.
use plx_plex::plex::{PlayQueueResult, ServerId};
use std::sync::{Arc, Mutex};

/// Where one Shuffle press's queue request stands.
enum State {
    /// The worker is still asking.
    Asking,
    /// The server answered a queue that starts on a playable episode.
    Landed(Box<PlayQueueResult>),
    /// No queue: no client, no machine id, a failed or refused POST, or an answer with nothing to
    /// play (`PlayQueueResult::shuffled_start`). Also a worker the OS refused to start.
    Failed,
}

/// One Shuffle press's queue request, shared by the worker that writes it once and the wait that
/// reads it. Cloned into the [`MenuPlayAwait`](super::input::MenuPlayAwait), which is `Clone`.
#[derive(Clone)]
pub(crate) struct Ticket(Arc<Mutex<State>>);

/// What a [`Ticket`] says on this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Poll {
    Asking,
    Landed,
    Failed,
}

impl Ticket {
    fn new(state: State) -> Self {
        Self(Arc::new(Mutex::new(state)))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn poll(&self) -> Poll {
        match &*self.lock() {
            State::Asking => Poll::Asking,
            State::Landed(_) => Poll::Landed,
            State::Failed => Poll::Failed,
        }
    }

    /// The landed queue, taken: a second take answers `None`.
    pub(crate) fn take(&self) -> Option<PlayQueueResult> {
        let mut state = self.lock();
        match std::mem::replace(&mut *state, State::Failed) {
            State::Landed(queue) => Some(*queue),
            other => {
                *state = other;
                None
            }
        }
    }

    fn settle(&self, queue: Option<PlayQueueResult>) {
        *self.lock() = match queue {
            Some(queue) => State::Landed(Box::new(queue)),
            None => State::Failed,
        };
    }

    /// A ticket whose queue has already landed (`Some`) or failed (`None`), for a test that drives
    /// the wait without a server.
    #[cfg(test)]
    pub(crate) fn settled_for_test(queue: Option<PlayQueueResult>) -> Self {
        let ticket = Self::new(State::Asking);
        ticket.settle(queue);
        ticket
    }
}

/// Ask server `sid` for a shuffled queue of the show or season `source_rk`, on a worker of its own.
/// The ticket answers [`Poll::Failed`] at once when there is no client for `sid` or the worker
/// could not start.
pub(crate) fn ask(sid: ServerId, source_rk: &str) -> Ticket {
    let ticket = Ticket::new(State::Asking);
    let Some(client) = plx_plex::plex::client_for(sid) else {
        plx_base::eventlog::log(&format!("shuffle: no server for rk={source_rk}"));
        ticket.settle(None);
        return ticket;
    };
    let (worker, rk) = (ticket.clone(), source_rk.to_owned());
    let started = plx_base::task::spawn_small("shuffle-queue", move || {
        // The machine id the queue's `uri` names: the registry's own for this server, else asked.
        let machine = match client.machine_id() {
            "" => client.machine_identity().unwrap_or_default(),
            known => known.to_owned(),
        };
        let queue = client.create_shuffled_play_queue(&machine, &rk);
        plx_base::eventlog::log(&match &queue {
            Some(q) => format!("shuffle: queue id={} rows={} rk={rk}", q.id, q.items.len()),
            None => format!("shuffle: no queue for rk={rk}"),
        });
        worker.settle(queue);
    });
    if !started {
        ticket.settle(None);
    }
    ticket
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> PlayQueueResult {
        let mut queue = PlayQueueResult::default();
        queue.id = 2;
        queue
    }

    /// A ticket answers what the worker settled, and its queue is taken once.
    #[test]
    fn a_ticket_hands_its_landed_queue_over_once() {
        let landed = Ticket::settled_for_test(Some(queue()));
        assert_eq!(landed.poll(), Poll::Landed);
        assert_eq!(landed.take().map(|q| q.id), Some(2));
        assert!(landed.take().is_none(), "taken once");
        let failed = Ticket::settled_for_test(None);
        assert_eq!(failed.poll(), Poll::Failed);
        assert!(failed.take().is_none());
        assert_eq!(Ticket::new(State::Asking).poll(), Poll::Asking);
    }

    /// A server the registry does not hold fails the press at once, with no worker started.
    #[test]
    fn a_press_on_an_unknown_server_fails_without_asking() {
        let _guard = plx_base::testlock::serial();
        plx_plex::plex::reset_servers_for_test();
        assert_eq!(ask(ServerId::from_raw(9), "50").poll(), Poll::Failed);
    }
}
