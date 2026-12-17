//! Where the window's data comes from: a driver and the target it connects to. The workspace's
//! sessions open their connections from it.

use std::sync::Arc;

use quary_core::driver::{ConnectionTarget, Driver};

use crate::demo::DemoDriver;

#[derive(Clone)]
pub struct Source {
    pub driver: Arc<dyn Driver>,
    pub target: ConnectionTarget,
}

impl Source {
    pub fn demo() -> Source {
        Source {
            driver: Arc::new(DemoDriver),
            target: ConnectionTarget::default(),
        }
    }

    pub fn postgres(url: String) -> Source {
        Source {
            driver: Arc::new(quary_pg::PgDriver),
            target: ConnectionTarget::new(url),
        }
    }
}
