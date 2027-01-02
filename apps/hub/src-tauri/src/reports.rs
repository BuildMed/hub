//! Development reports in the app (`hub_engine::reports`): when to look for
//! them, and whose answer counts.

use std::sync::Arc;

use hub_engine::reports::{Outbox, Reports, Sender};
use hub_engine::sign_in::{Account, Handover, Held, SignInError, Supabase};
use tauri::Manager;

use crate::crash_reports;

pub type ReportSender = Arc<Sender<Supabase>>;

/// This user's answers and folder, or `None` where MedSim's Development version
/// doesn't run.
pub type OfThisUser = Option<Arc<Reports>>;

pub fn reports(app: &tauri::App) -> OfThisUser {
    let file = app.path().app_local_data_dir().ok()?.join("reports.json");
    Some(Arc::new(Reports::new(Outbox::of_this_user()?, file)))
}

/// The hub's own crash reports go by the same answer, and like MedSim's only
/// while the one who gave it is signed in. It may have been given in another
/// open hub, so this is asked now and then. Never on an async thread: it reads
/// files and can wait for another hub.
pub fn follow(reports: &OfThisUser, account: &Account<Supabase>) {
    // Until it is done, no handover makes what was read here untrue.
    let _held = account.hold();
    let ticket = || {
        let who = account.who().ok()??;
        reports.as_ref()?.ticket(&who).ok()?
    };
    crash_reports::allow(ticket());
}

/// The answer belongs to the account, so it ends with it.
pub fn hand_over(reports: &OfThisUser, held: &Held, to: Handover<'_>) -> Result<(), SignInError> {
    // Until it is known who comes.
    crash_reports::allow(None);
    match reports {
        Some(reports) => reports.hand_over(held, to).map_err(|_| SignInError::Store),
        // Windows couldn't say where the folder is. An answer of before may
        // still be in it, and would outlast this.
        None if cfg!(windows) => Err(SignInError::Store),
        None => Ok(()),
    }
}
