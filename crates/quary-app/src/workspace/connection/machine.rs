//! How a workspace's connection stands: opening in stages, open, dropped and coming back, or
//! gone with the reason why.

use quary_core::error::DbError;
use quary_core::session::Health;
use rune::machine::Effects;

/// What opening a workspace is waiting for, in the order it happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The connection's SSH tunnel.
    Tunnel,
    /// The database server.
    Server,
    /// What the database holds.
    Schema,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting(Stage),
    /// Connected, with the database's name.
    Ready(String),
    /// A session lost its connection and is opening a new one.
    Reconnecting {
        database: String,
    },
    /// The workspace could not be opened.
    Failed(DbError),
    /// The workspace was open, and no reconnect got through.
    Lost {
        database: String,
        error: DbError,
    },
    /// The user stopped opening it.
    Cancelled,
}

impl Conn {
    /// Before anything was tried.
    pub fn starting(tunnel: bool) -> Conn {
        Conn::Connecting(if tunnel { Stage::Tunnel } else { Stage::Server })
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Conn::Ready(_))
    }

    /// The name of the database, once the workspace was open.
    pub fn database(&self) -> Option<&str> {
        match self {
            Conn::Ready(database) | Conn::Reconnecting { database } | Conn::Lost { database, .. } => Some(database),
            Conn::Connecting(_) | Conn::Failed(_) | Conn::Cancelled => None,
        }
    }

    /// Whether connecting waits for the user to ask again.
    pub fn is_down(&self) -> bool {
        matches!(self, Conn::Failed(_) | Conn::Lost { .. } | Conn::Cancelled)
    }

    /// The connection in a word or two, for a status bar: the database's name while it is open.
    pub fn label(&self) -> &str {
        match self {
            Conn::Connecting(_) => "Connecting…",
            Conn::Ready(database) => database,
            Conn::Reconnecting { .. } => "Reconnecting…",
            Conn::Failed(_) | Conn::Lost { .. } | Conn::Cancelled => "Not connected",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Open the workspace, whatever came before; `tunnel` when it goes through one.
    Connect {
        tunnel: bool,
    },
    TunnelOpened,
    /// A session's word on its connection. Every session reaches the same server.
    Health(Health),
    /// The metadata session read the server and its objects, or could not.
    Opened(Result<String, DbError>),
    /// The user stopped opening the workspace, or waiting for it to come back.
    Cancel,
    /// The user asked to try again.
    Retry {
        tunnel: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Read the server and its objects on the metadata session, which connects when it has to.
    Open,
    /// End every session and the tunnel.
    Close,
    /// Read the catalog again: it may have changed while there was no connection.
    Reload,
    /// Read what the sidebar still waits for, and what it could not read.
    Resume,
    /// Reconnect now instead of after the next wait.
    Hurry,
}

pub fn step(state: &mut Conn, event: Event) -> Effects<Effect> {
    match event {
        Event::Connect { tunnel } => {
            *state = Conn::starting(tunnel);
            Effects::one(Effect::Open)
        }
        Event::TunnelOpened => {
            if *state == Conn::Connecting(Stage::Tunnel) {
                *state = Conn::Connecting(Stage::Server);
            }
            Effects::none()
        }
        Event::Health(health) => heard(state, health),
        Event::Opened(Ok(database)) => {
            *state = Conn::Ready(database);
            Effects::one(Effect::Reload)
        }
        Event::Opened(Err(error)) => {
            down(state, error);
            Effects::none()
        }
        Event::Cancel => {
            *state = match &*state {
                Conn::Connecting(_) => Conn::Cancelled,
                Conn::Reconnecting { database } => Conn::Lost {
                    database: database.clone(),
                    error: DbError::new("Reconnecting was cancelled."),
                },
                Conn::Ready(_) | Conn::Failed(_) | Conn::Lost { .. } | Conn::Cancelled => return Effects::none(),
            };
            Effects::one(Effect::Close)
        }
        Event::Retry { tunnel } => {
            *state = match &*state {
                Conn::Failed(_) | Conn::Cancelled => Conn::starting(tunnel),
                Conn::Lost { database, .. } => Conn::Reconnecting {
                    database: database.clone(),
                },
                Conn::Reconnecting { .. } => return Effects::one(Effect::Hurry),
                Conn::Connecting(_) | Conn::Ready(_) => return Effects::none(),
            };
            Effects::one(Effect::Open)
        }
    }
}

fn heard(state: &mut Conn, health: Health) -> Effects<Effect> {
    let next = match (&*state, health) {
        (Conn::Connecting(_), Health::Connected) => Conn::Connecting(Stage::Schema),
        (Conn::Failed(_) | Conn::Cancelled, Health::Connected) => {
            *state = Conn::Connecting(Stage::Schema);
            return Effects::one(Effect::Open);
        }
        (Conn::Reconnecting { database } | Conn::Lost { database, .. }, Health::Connected | Health::NoRoom) => {
            *state = Conn::Ready(database.clone());
            return Effects::one(Effect::Resume);
        }
        (Conn::Ready(database) | Conn::Lost { database, .. }, Health::Reconnecting)
        | (Conn::Lost { database, .. }, Health::Connecting) => Conn::Reconnecting {
            database: database.clone(),
        },
        (Conn::Connecting(_), Health::Lost(_)) => return Effects::none(),
        (Conn::Reconnecting { .. }, Health::Stopped(error)) => {
            down(state, error);
            return Effects::none();
        }
        (_, Health::Lost(error)) => {
            down(state, error);
            return Effects::none();
        }
        _ => return Effects::none(),
    };
    *state = next;
    Effects::none()
}

fn down(state: &mut Conn, error: DbError) {
    *state = match state.database() {
        Some(database) => Conn::Lost {
            database: database.to_owned(),
            error,
        },
        None => Conn::Failed(error),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused() -> DbError {
        DbError::new("connection refused")
    }

    fn after(mut state: Conn, event: Event) -> (Conn, Vec<Effect>) {
        let effects = step(&mut state, event).into_iter().collect();
        (state, effects)
    }

    fn ready() -> Conn {
        Conn::Ready("shop".into())
    }

    fn reconnecting() -> Conn {
        Conn::Reconnecting {
            database: "shop".into(),
        }
    }

    fn lost() -> Conn {
        Conn::Lost {
            database: "shop".into(),
            error: refused(),
        }
    }

    fn every() -> [Conn; 6] {
        [
            Conn::Connecting(Stage::Server),
            ready(),
            reconnecting(),
            Conn::Failed(refused()),
            lost(),
            Conn::Cancelled,
        ]
    }

    #[test]
    fn opening_goes_through_the_tunnel_the_server_and_the_schema() {
        let (state, effects) = after(Conn::Cancelled, Event::Connect { tunnel: true });
        assert_eq!(
            (state.clone(), effects),
            (Conn::Connecting(Stage::Tunnel), vec![Effect::Open])
        );
        let (state, _) = after(state, Event::Health(Health::Connecting));
        assert_eq!(state, Conn::Connecting(Stage::Tunnel));
        let (state, _) = after(state, Event::TunnelOpened);
        assert_eq!(state, Conn::Connecting(Stage::Server));
        let (state, _) = after(state, Event::Health(Health::Connected));
        assert_eq!(state, Conn::Connecting(Stage::Schema));
        let (state, _) = after(state, Event::TunnelOpened);
        assert_eq!(state, Conn::Connecting(Stage::Schema), "a second session came later");
        let (state, effects) = after(state, Event::Opened(Ok("shop".into())));
        assert_eq!((state, effects), (ready(), vec![Effect::Reload]));
    }

    #[test]
    fn a_connection_without_a_tunnel_starts_at_the_server() {
        let (state, _) = after(Conn::Cancelled, Event::Connect { tunnel: false });
        assert_eq!(state, Conn::Connecting(Stage::Server));
    }

    #[test]
    fn opening_that_fails_says_why_and_a_retry_starts_over() {
        let (state, _) = after(
            Conn::Connecting(Stage::Server),
            Event::Health(Health::Lost(DbError::new("a tab's"))),
        );
        assert_eq!(state, Conn::Connecting(Stage::Server), "the opening says so itself");
        let (state, effects) = after(state, Event::Opened(Err(refused())));
        assert_eq!((state.clone(), effects), (Conn::Failed(refused()), vec![]));
        assert_eq!(
            after(state, Event::Retry { tunnel: true }),
            (Conn::Connecting(Stage::Tunnel), vec![Effect::Open])
        );
    }

    #[test]
    fn cancelling_ends_the_sessions_and_only_works_while_there_is_something_to_wait_for() {
        let connecting = Conn::Connecting(Stage::Tunnel);
        assert_eq!(after(connecting, Event::Cancel), (Conn::Cancelled, vec![Effect::Close]));
        let (state, effects) = after(reconnecting(), Event::Cancel);
        assert_eq!(effects, [Effect::Close]);
        assert!(matches!(&state, Conn::Lost { database, .. } if database == "shop"));
        for state in every() {
            if !matches!(state, Conn::Connecting(_) | Conn::Reconnecting { .. }) {
                assert_eq!(after(state.clone(), Event::Cancel), (state, vec![]));
            }
        }
    }

    #[test]
    fn a_dropped_connection_comes_back_or_is_lost_with_its_database_known() {
        let (state, _) = after(ready(), Event::Health(Health::Reconnecting));
        assert_eq!(state, reconnecting());
        assert_eq!(
            after(state.clone(), Event::Health(Health::Connected)),
            (ready(), vec![Effect::Resume])
        );
        let (state, _) = after(state, Event::Health(Health::Lost(refused())));
        assert_eq!(state, lost());
        assert_eq!(
            after(state.clone(), Event::Health(Health::Connecting)),
            (reconnecting(), vec![]),
            "a run after it was lost connects again"
        );
        assert_eq!(
            after(state.clone(), Event::Retry { tunnel: true }),
            (reconnecting(), vec![Effect::Open])
        );
        assert_eq!(after(reconnecting(), Event::Opened(Err(refused()))), (lost(), vec![]));
        assert_eq!(
            after(state, Event::Opened(Ok("shop".into()))),
            (ready(), vec![Effect::Reload])
        );
    }

    #[test]
    fn a_retry_while_reconnecting_tries_now() {
        assert_eq!(
            after(reconnecting(), Event::Retry { tunnel: false }),
            (reconnecting(), vec![Effect::Hurry])
        );
    }

    #[test]
    fn a_run_that_stops_waiting_takes_only_a_window_down_that_is_not_connected() {
        let stopped = || Event::Health(Health::Stopped(refused()));
        assert_eq!(after(reconnecting(), stopped()), (lost(), vec![]));
        for state in [ready(), Conn::Connecting(Stage::Server), Conn::Cancelled] {
            assert_eq!(after(state.clone(), stopped()), (state, vec![]));
        }
    }

    #[test]
    fn a_server_without_room_for_another_session_is_not_lost() {
        for state in [reconnecting(), lost()] {
            let after = after(state, Event::Health(Health::NoRoom));
            assert_eq!(after, (ready(), vec![Effect::Resume]));
        }
        for state in [ready(), Conn::Connecting(Stage::Server), Conn::Cancelled] {
            assert_eq!(after(state.clone(), Event::Health(Health::NoRoom)), (state, vec![]));
        }
    }

    #[test]
    fn a_tab_that_gets_through_opens_a_workspace_that_did_not() {
        for state in [Conn::Failed(refused()), Conn::Cancelled] {
            let (same, _) = after(state.clone(), Event::Health(Health::Connecting));
            assert_eq!(same, state);
            assert_eq!(
                after(state, Event::Health(Health::Connected)),
                (Conn::Connecting(Stage::Schema), vec![Effect::Open])
            );
        }
    }

    #[test]
    fn another_session_opening_changes_nothing_on_an_open_workspace() {
        for health in [Health::Connecting, Health::Connected] {
            assert_eq!(after(ready(), Event::Health(health)), (ready(), vec![]));
        }
        assert_eq!(after(ready(), Event::Retry { tunnel: false }), (ready(), vec![]));
    }

    #[test]
    fn only_a_connection_that_is_down_waits_for_the_user() {
        let down: Vec<bool> = every().iter().map(Conn::is_down).collect();
        assert_eq!(down, [false, false, false, true, true, true]);
        let labels: Vec<String> = every().iter().map(|c| c.label().to_owned()).collect();
        assert_eq!(
            labels,
            [
                "Connecting…",
                "shop",
                "Reconnecting…",
                "Not connected",
                "Not connected",
                "Not connected"
            ]
        );
    }
}
