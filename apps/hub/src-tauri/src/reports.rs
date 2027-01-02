//! Development reports in the app (`hub_engine::reports`): when to look for
//! them, and whose answer counts.

use std::sync::Arc;

use hub_engine::reports::{Outbox, Reports, Sender};
use hub_engine::sign_in::{Account, Handover, SignInError, Supabase};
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
/// open hub, so this is asked now and then.
pub fn follow(reports: &OfThisUser, account: &Account<Supabase>) {
    let yes = || {
        let who = account.who().ok()??;
        reports.as_ref()?.ticket(&who).ok()?
    };
    crash_reports::allow(yes().is_some());
}

/// The answer belongs to the account, so it ends with it.
pub fn hand_over(reports: &Reports, to: Handover<'_>) -> Result<(), SignInError> {
    // Until it is known who comes.
    crash_reports::allow(false);
    reports.hand_over(to).map_err(|_| SignInError::Store)
}
