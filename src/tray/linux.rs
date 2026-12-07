//! The tray on Linux: a StatusNotifierItem through ksni, notifications through notify-rust.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use anyhow::{Result, anyhow};
use ksni::MenuItem;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};

use super::icon;
use super::view::{Item, Notice};

/// The sizes of the tray icon, in pixels.
const ICON_SIZES: [u32; 2] = [22, 44];
/// The size of the rings in the menu, in pixels.
const MENU_ICON_SIZE: u32 = 32;

/// What the user chose in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEvent {
    Refresh,
    Quit,
}

/// The tray icon and its menu.
pub struct Ui {
    handle: Handle<TrayState>,
    available: Arc<AtomicBool>,
}

impl Ui {
    /// Shows the tray icon; what the user chooses in its menu goes to `events`.
    pub fn spawn(events: Sender<UiEvent>) -> Result<Self> {
        let available = Arc::new(AtomicBool::new(true));
        let state = TrayState {
            menu: Vec::new(),
            value: None,
            events,
            available: Arc::clone(&available),
        };
        // Right after logging in, the tray host may not be up yet: wait for it.
        let handle = state
            .assume_sni_available(true)
            .spawn()
            .map_err(|e| anyhow!("cannot show the tray icon: {e}"))?;
        Ok(Self { handle, available })
    }

    pub fn show(&self, menu: Vec<Item>, value: Option<u8>) {
        self.handle.update(|state| {
            state.menu = menu;
            state.value = value;
        });
    }

    /// Whether a tray host shows the icon.
    pub fn available(&self) -> bool {
        self.available.load(Ordering::Relaxed)
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub fn shutdown(self) {
        self.handle.shutdown().wait();
    }
}

/// Shows `notice` as a desktop notification; it needs no tray icon.
pub fn notify(notice: &Notice) -> Result<()> {
    notify_rust::Notification::new()
        .appname("credhop")
        .summary(&notice.summary)
        .body(&notice.body)
        .show()
        .map_err(|e| anyhow!("cannot show a notification: {e}"))?;
    Ok(())
}

/// What ksni shows.
struct TrayState {
    menu: Vec<Item>,
    value: Option<u8>,
    events: Sender<UiEvent>,
    available: Arc<AtomicBool>,
}

impl ksni::Tray for TrayState {
    fn id(&self) -> String {
        "credhop".to_owned()
    }

    fn title(&self) -> String {
        "credhop".to_owned()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        ICON_SIZES
            .into_iter()
            .map(|size| ksni::Icon {
                width: size as i32,
                height: size as i32,
                data: icon::argb(&icon::ring(self.value, size)),
            })
            .collect()
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = menu_items(&self.menu);
        items.push(action("Refresh now", UiEvent::Refresh));
        items.push(action("Quit", UiEvent::Quit));
        items
    }

    fn watcher_online(&self) {
        self.available.store(true, Ordering::Relaxed);
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        self.available.store(false, Ordering::Relaxed);
        // Keep running: the host may come back, as after gnome-shell restarts.
        true
    }
}

/// A menu item that sends `event`.
fn action(label: &str, event: UiEvent) -> MenuItem<TrayState> {
    StandardItem {
        label: escape(label),
        activate: Box::new(move |state: &mut TrayState| {
            // The loop has stopped listening only when the tray is going away.
            let _ = state.events.send(event);
        }),
        ..Default::default()
    }
    .into()
}

/// The menu model as ksni items.
fn menu_items<T>(menu: &[Item]) -> Vec<MenuItem<T>> {
    menu.iter()
        .map(|item| match item {
            Item::Heading(label) | Item::Status(label) => StandardItem {
                label: escape(label),
                enabled: false,
                ..Default::default()
            }
            .into(),
            Item::Account { label, live } => CheckmarkItem {
                label: escape(label),
                checked: *live,
                ..Default::default()
            }
            .into(),
            Item::Limit { label, left, .. } => with_ring(label, Some(*left)),
            Item::Note(label) => with_ring(label, None),
            Item::Problem { headline, details } if details.is_empty() => with_ring(headline, None),
            Item::Problem { headline, details } => SubMenu {
                label: escape(headline),
                icon_data: ring_png(None),
                submenu: details
                    .iter()
                    .map(|line| {
                        StandardItem {
                            label: escape(line),
                            ..Default::default()
                        }
                        .into()
                    })
                    .collect(),
                ..Default::default()
            }
            .into(),
            Item::Separator => MenuItem::Separator,
        })
        .collect()
}

fn with_ring<T>(label: &str, left: Option<u8>) -> MenuItem<T> {
    StandardItem {
        label: escape(label),
        icon_data: ring_png(left),
        ..Default::default()
    }
    .into()
}

/// A ring for the menu, as PNG.
fn ring_png(left: Option<u8>) -> Vec<u8> {
    let size = MENU_ICON_SIZE;
    icon::png(&icon::ring(left, size), size, size)
}

/// `label` for dbusmenu, which takes `_` as an access key marker.
fn escape(label: &str) -> String {
    label.replace('_', "__")
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn labels_escape_underscores() {
        assert_eq!(escape("my_work_acct"), "my__work__acct");
    }

    #[test]
    fn menu_items_follow_the_model() {
        let items = menu_items::<()>(&[
            Item::Heading("Claude Code".to_owned()),
            Item::Account {
                label: "team_b · erin@example.com".to_owned(),
                live: true,
            },
            Item::Limit {
                label: "    5h  77%".to_owned(),
                left: 77,
                window: "5h".to_owned(),
                resets_in: None,
            },
            Item::Note("    not checked yet".to_owned()),
            Item::Problem {
                headline: "    error: x".to_owned(),
                details: vec!["error: x; y".to_owned()],
            },
            Item::Problem {
                headline: "    access token expired".to_owned(),
                details: vec![],
            },
            Item::Separator,
            Item::Status("Last checked 2m ago".to_owned()),
        ]);

        let [
            MenuItem::Standard(heading),
            MenuItem::Checkmark(account),
            MenuItem::Standard(limit),
            MenuItem::Standard(note),
            MenuItem::SubMenu(problem),
            MenuItem::Standard(plain),
            MenuItem::Separator,
            MenuItem::Standard(status),
        ] = &items[..]
        else {
            panic!("unexpected kinds of items");
        };
        assert_eq!(
            (heading.label.as_str(), heading.enabled),
            ("Claude Code", false)
        );
        assert_eq!(
            (account.label.as_str(), account.checked),
            ("team__b · erin@example.com", true)
        );
        assert_eq!(limit.icon_data, ring_png(Some(77)));
        assert_eq!(note.icon_data, ring_png(None));
        assert_eq!(
            (problem.label.as_str(), &problem.icon_data),
            ("    error: x", &ring_png(None))
        );
        assert!(
            matches!(&problem.submenu[..], [MenuItem::Standard(line)] if line.label == "error: x; y")
        );
        assert_eq!(plain.label, "    access token expired");
        assert_eq!(
            (status.label.as_str(), status.enabled),
            ("Last checked 2m ago", false)
        );
    }

    fn state(available: &Arc<AtomicBool>) -> (TrayState, mpsc::Receiver<UiEvent>) {
        let (events, received) = mpsc::channel();
        let state = TrayState {
            menu: vec![Item::Status("Not checked yet".to_owned())],
            value: None,
            events,
            available: Arc::clone(available),
        };
        (state, received)
    }

    #[test]
    fn the_menu_ends_with_refresh_and_quit() {
        let available = Arc::new(AtomicBool::new(true));
        let (mut state, received) = state(&available);

        let items = ksni::Tray::menu(&state);
        let [.., MenuItem::Standard(refresh), MenuItem::Standard(quit)] = &items[..] else {
            panic!("unexpected kinds of items");
        };
        assert_eq!(
            (refresh.label.as_str(), quit.label.as_str()),
            ("Refresh now", "Quit")
        );
        (refresh.activate)(&mut state);
        (quit.activate)(&mut state);
        assert_eq!(received.try_recv(), Ok(UiEvent::Refresh));
        assert_eq!(received.try_recv(), Ok(UiEvent::Quit));
    }

    #[test]
    fn a_missing_tray_host_is_waited_for() {
        let available = Arc::new(AtomicBool::new(true));
        let (state, _received) = state(&available);

        assert!(ksni::Tray::watcher_offline(&state, ksni::OfflineReason::No));
        assert!(!available.load(Ordering::Relaxed));
        ksni::Tray::watcher_online(&state);
        assert!(available.load(Ordering::Relaxed));
    }

    #[test]
    fn the_icon_comes_in_two_sizes() {
        let available = Arc::new(AtomicBool::new(true));
        let (state, _received) = state(&available);

        let icons = ksni::Tray::icon_pixmap(&state);

        let sizes: Vec<_> = icons
            .iter()
            .map(|icon| (icon.width, icon.height, icon.data.len()))
            .collect();
        assert_eq!(sizes, [(22, 22, 22 * 22 * 4), (44, 44, 44 * 44 * 4)]);
    }
}
