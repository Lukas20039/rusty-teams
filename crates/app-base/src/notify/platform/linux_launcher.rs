//! Unread count on the taskbar icon through `com.canonical.Unity.LauncherEntry`, which KDE
//! Plasma's task manager, Dash to Dock and others read. The bus connection stays open: Plasma
//! drops the badge when the sender leaves the bus.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::OnceCell;
use zbus::Connection;
use zbus::zvariant::Value;

use crate::linux_desktop::DESKTOP_ID;

const PATH: &str = "/com/canonical/unity/launcherentry/rusty_teams";
const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
/// Extra `.desktop` id for builds launched from a renamed entry, e.g. `rusty-teams-fork`.
const ENTRY_ENV: &str = "RUSTY_TEAMS_DESKTOP_ENTRY";

static LATEST: AtomicUsize = AtomicUsize::new(0);

pub fn set_launcher_count(count: usize) {
    LATEST.store(count, Ordering::SeqCst);
    crate::runtime::handle().spawn(async {
        let Some(connection) = connection().await else {
            return;
        };
        let count = LATEST.load(Ordering::SeqCst);
        for uri in app_uris(std::env::var(ENTRY_ENV).ok()) {
            let properties = HashMap::from([
                ("count", Value::I64(count as i64)),
                ("count-visible", Value::Bool(count > 0)),
            ]);
            if let Err(error) = connection
                .emit_signal(None::<&str>, PATH, INTERFACE, "Update", &(uri, properties))
                .await
            {
                log::warn!("launcher badge update failed: {error}");
            }
        }
    });
}

async fn connection() -> Option<&'static Connection> {
    static CONNECTION: OnceCell<Option<Connection>> = OnceCell::const_new();
    CONNECTION
        .get_or_init(|| async {
            Connection::session()
                .await
                .inspect_err(|error| log::warn!("launcher badge unavailable: {error}"))
                .ok()
        })
        .await
        .as_ref()
}

fn app_uris(extra_entry: Option<String>) -> Vec<String> {
    let mut ids = vec![DESKTOP_ID.to_owned()];
    if let Some(id) = extra_entry.map(|id| id.trim_end_matches(".desktop").to_owned())
        && !id.is_empty()
        && !ids.contains(&id)
    {
        ids.push(id);
    }
    ids.into_iter()
        .map(|id| format!("application://{id}.desktop"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_uris_add_a_renamed_entry_once() {
        assert_eq!(app_uris(None), ["application://rusty-teams.desktop"]);
        assert_eq!(
            app_uris(Some("rusty-teams-fork.desktop".into())),
            [
                "application://rusty-teams.desktop",
                "application://rusty-teams-fork.desktop"
            ]
        );
        assert_eq!(app_uris(Some("rusty-teams".into())).len(), 1);
        assert_eq!(app_uris(Some(String::new())).len(), 1);
    }
}
