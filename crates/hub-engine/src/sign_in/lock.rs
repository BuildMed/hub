//! One change at a time, also between two hubs that this user has open.

use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

/// How often to try the file before going on without it, and how far apart.
const TRIES: u32 = 6;
const BETWEEN: Duration = Duration::from_millis(100);

/// For who is signed in and what hangs on it: the stored session, and the
/// answer about development reports. Whoever changes one of them holds this
/// from the last look at it until the change is made.
///
/// Hold it for work on this PC only, never while waiting for the network.
#[derive(Clone, Debug)]
pub struct UserLock(PathBuf);

/// Ends the hold when dropped. It also ends with the hub.
pub struct Held {
    _file: Option<File>,
    alone: bool,
}

impl UserLock {
    /// `file` is for this alone. It holds nothing.
    pub fn new(file: PathBuf) -> Self {
        Self(file)
    }

    /// Waits until nobody else holds it. If the file can't be locked, it goes
    /// on without: see [`Held::is_alone`].
    pub fn hold(&self) -> Held {
        let file = try_again(|| self.lock());
        Held {
            alone: file.is_some(),
            _file: file,
        }
    }

    /// The same where waiting would hold others up.
    pub(super) async fn hold_async(&self) -> Held {
        let lock = self.clone();
        let held = tokio::task::spawn_blocking(move || lock.hold()).await;
        // Only while the hub closes.
        held.unwrap_or(Held {
            _file: None,
            alone: false,
        })
    }

    fn lock(&self) -> io::Result<File> {
        if let Some(folder) = self.0.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.0)?;
        file.lock()?;
        Ok(file)
    }
}

impl Held {
    /// For an account that no other hub knows of.
    pub(crate) fn without_others() -> Self {
        Self {
            _file: None,
            alone: true,
        }
    }

    /// Whether another hub is surely kept out. A sign-in, a sign-out and a no
    /// go ahead even if not. A yes, a renewal, a report and the clearing up
    /// don't.
    pub fn is_alone(&self) -> bool {
        self.alone
    }
}

/// A virus scanner, for one, can have the file to itself for a moment.
fn try_again<T>(mut attempt: impl FnMut() -> io::Result<T>) -> Option<T> {
    for _ in 1..TRIES {
        match attempt() {
            Ok(done) => return Some(done),
            Err(_) => std::thread::sleep(BETWEEN),
        }
    }
    attempt().ok()
}

#[cfg(test)]
#[test]
fn a_file_that_is_taken_for_a_moment_is_tried_again() {
    for free_after in [0, 2, TRIES - 1, TRIES] {
        let mut tried = 0;
        let held = try_again(|| {
            tried += 1;
            match tried > free_after {
                true => Ok(()),
                false => Err(io::Error::other("taken")),
            }
        });
        assert_eq!(held.is_some(), free_after < TRIES);
        assert_eq!(tried, TRIES.min(free_after + 1));
    }
}
