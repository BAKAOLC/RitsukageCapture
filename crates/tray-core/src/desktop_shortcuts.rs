use super::{ShortcutAction, ShortcutGesture, TrayError};
use std::sync::mpsc::{self, Receiver, Sender};

#[cfg(target_os = "macos")]
#[path = "mac_shortcuts.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "linux_shortcuts.rs"]
mod native;

pub struct NativeBinding {
    pub id: String,
    pub description: String,
    pub gesture: ShortcutGesture,
    pub action: ShortcutAction,
}

type Event = Result<ShortcutAction, String>;

struct Sink {
    sender: Sender<Event>,
    wake: Box<dyn Fn() + Send + Sync>,
}
impl Sink {
    fn send(&self, result: Event) {
        if self.sender.send(result).is_ok() {
            (self.wake)();
        }
    }
}

/// Batch registration allows the Wayland portal to request one approval for
/// the configured shortcuts. Dropping the subscription releases every grab.
pub struct DesktopShortcuts {
    receiver: Receiver<Event>,
    _registration: native::Registration,
}
impl DesktopShortcuts {
    pub fn register(
        bindings: Vec<NativeBinding>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, TrayError> {
        let (sender, receiver) = mpsc::channel();
        let sink = Sink {
            sender,
            wake: Box::new(wake),
        };
        let registration =
            native::register(bindings, sink).map_err(TrayError::ShortcutRegistration)?;
        Ok(Self {
            receiver,
            _registration: registration,
        })
    }
    pub fn try_next(&self) -> Option<Event> {
        self.receiver.try_recv().ok()
    }
}
