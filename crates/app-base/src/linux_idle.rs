//! System-wide idle time on a Wayland session via `ext-idle-notify-v1`.
//!
//! Wayland idle follows <https://github.com/danieldaeschle/rusty-teams/pull/96>
//! by Lukas Grundtner. This product line ships only that Wayland slice because
//! it does not run X11 sessions. Without `WAYLAND_DISPLAY`, or when the
//! compositor does not offer the protocol, this returns `None` and presence
//! stays based on input inside the app window.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

/// The compositor reports idle only after this much quiet, so it is added back on.
const NOTIFY_AFTER: Duration = Duration::from_secs(5);
const INPUT_IDLE_VERSION: u32 = 2;
const RETRY_AFTER: Duration = Duration::from_secs(30);

#[derive(Default)]
struct WaylandIdle {
    available: bool,
    idle_since: Option<Instant>,
}

pub fn system_idle() -> Option<Duration> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        wayland_idle()
    } else {
        None
    }
}

fn wayland_idle() -> Option<Duration> {
    static STATE: OnceLock<Arc<Mutex<WaylandIdle>>> = OnceLock::new();
    let state = STATE.get_or_init(|| {
        let state = Arc::new(Mutex::new(WaylandIdle::default()));
        let watched = state.clone();
        let _ = std::thread::Builder::new()
            .name("wayland-idle".into())
            .spawn(move || {
                loop {
                    let error = watch_wayland(&watched);
                    if let Ok(mut state) = watched.lock() {
                        *state = WaylandIdle::default();
                    }
                    crate::diagnostics::record(format!(
                        "presence: wayland idle stopped ({error}), retrying in {} s",
                        RETRY_AFTER.as_secs()
                    ));
                    std::thread::sleep(RETRY_AFTER);
                }
            });
        state
    });
    let state = state.lock().ok()?;
    state
        .available
        .then(|| idle_duration(state.idle_since, Instant::now()))
}

pub fn idle_duration(idle_since: Option<Instant>, now: Instant) -> Duration {
    idle_since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
}

struct Watcher {
    state: Arc<Mutex<WaylandIdle>>,
}

/// Returns only when the connection fails, with the reason.
fn watch_wayland(state: &Arc<Mutex<WaylandIdle>>) -> String {
    match watch_until_error(state) {
        Err(error) => error,
    }
}

fn watch_until_error(state: &Arc<Mutex<WaylandIdle>>) -> Result<std::convert::Infallible, String> {
    let connection = Connection::connect_to_env().map_err(|error| error.to_string())?;
    let (globals, mut queue) =
        registry_queue_init::<Watcher>(&connection).map_err(|error| error.to_string())?;
    let handle = queue.handle();
    let seat: wl_seat::WlSeat = globals
        .bind(&handle, 1..=1, ())
        .map_err(|error| error.to_string())?;
    let notifier: ExtIdleNotifierV1 = globals
        .bind(&handle, 1..=INPUT_IDLE_VERSION, ())
        .map_err(|error| error.to_string())?;
    let timeout = NOTIFY_AFTER.as_millis() as u32;
    // Version 2 counts input only, like Windows' last-input time. Version 1 also
    // honours idle inhibitors such as a playing video.
    let _notification = if notifier.version() >= INPUT_IDLE_VERSION {
        notifier.get_input_idle_notification(timeout, &seat, &handle, ())
    } else {
        notifier.get_idle_notification(timeout, &seat, &handle, ())
    };
    if let Ok(mut state) = state.lock() {
        state.available = true;
    }
    let mut watcher = Watcher {
        state: state.clone(),
    };
    loop {
        queue
            .blocking_dispatch(&mut watcher)
            .map_err(|error| error.to_string())?;
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for Watcher {
    fn event(
        watcher: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Ok(mut state) = watcher.state.lock() else {
            return;
        };
        match event {
            ext_idle_notification_v1::Event::Idled => {
                state.idle_since = Instant::now().checked_sub(NOTIFY_AFTER);
            }
            ext_idle_notification_v1::Event::Resumed => state.idle_since = None,
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Watcher {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Watcher {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for Watcher {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_counts_from_the_reported_start_and_is_zero_while_active() {
        let now = Instant::now();
        assert_eq!(idle_duration(None, now), Duration::ZERO);
        let since = now.checked_sub(Duration::from_secs(400)).unwrap();
        assert_eq!(idle_duration(Some(since), now), Duration::from_secs(400));
    }
}
