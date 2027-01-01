use super::{TrayAction, TrayAppearance, TrayError, TrayMenu, TrayService};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tray_icon::menu::{
    CheckMenuItem, Icon as MenuIcon, IconMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem,
    PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub struct DesktopTray {
    icon: Option<TrayIcon>,
    appearance: TrayAppearance,
    routes: Arc<Routes>,
}

struct Routes {
    callback: Box<dyn Fn(TrayAction) + Send + Sync>,
    current: Mutex<Snapshot>,
    #[cfg(target_os = "macos")]
    click_sequence: std::sync::atomic::AtomicUsize,
}
struct Snapshot {
    gestures: [TrayAction; 3],
    actions: HashMap<MenuId, TrayAction>,
}

#[cfg(target_os = "macos")]
fn left_click(routes: &Arc<Routes>, state: MouseButtonState) -> TrayAction {
    use dispatch2::{DispatchQueue, DispatchTime};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags};
    use std::sync::atomic::Ordering;

    // tray-icon forwards AppKit mouse events synchronously, without their click count.
    let event = MainThreadMarker::new()
        .and_then(|mtm| NSApplication::sharedApplication(mtm).currentEvent());
    if event
        .as_ref()
        .is_some_and(|e| e.modifierFlags().contains(NSEventModifierFlags::Control))
    {
        return TrayAction::None;
    }
    let repeated = event.is_some_and(|e| e.clickCount() > 1);
    if state == MouseButtonState::Down {
        if repeated {
            routes.click_sequence.fetch_add(1, Ordering::Relaxed);
        }
        return TrayAction::None;
    }
    let [single, double, _] = routes.current.lock().unwrap().gestures;
    if repeated {
        return double;
    }
    if double == TrayAction::None || single == TrayAction::None {
        return single;
    }
    let sequence = routes.click_sequence.load(Ordering::Relaxed);
    let routes = Arc::downgrade(routes);
    let deadline = DispatchTime::NOW.time((NSEvent::doubleClickInterval() * 1e9) as i64);
    let _ = DispatchQueue::main().after(deadline, move || {
        if let Some(routes) = routes.upgrade() {
            if routes.click_sequence.load(Ordering::Relaxed) == sequence {
                (routes.callback)(single);
            }
        }
    });
    TrayAction::None
}

fn unavailable(e: impl ToString) -> TrayError {
    TrayError::Unavailable(e.to_string())
}

fn group_icon(color: u32, active: bool) -> Result<MenuIcon, TrayError> {
    let [a, r, g, b] = color.to_be_bytes();
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            let distance = (x as f32 - 7.5).hypot(y as f32 - 7.5);
            let opacity = if active {
                (3.5 - distance).max(1.25 - (distance - 7.25).abs())
            } else {
                5.5 - distance
            };
            pixels.extend([r, g, b, (f32::from(a) * opacity.clamp(0., 1.)) as u8]);
        }
    }
    MenuIcon::from_rgba(pixels, 16, 16).map_err(unavailable)
}

fn native_item(
    item: &super::MenuItem,
    actions: &mut HashMap<MenuId, TrayAction>,
) -> Result<Box<dyn IsMenuItem>, TrayError> {
    if item.label.is_empty() {
        return Ok(Box::new(PredefinedMenuItem::separator()));
    }
    let mut label = item.label.replace('&', "&&");
    if !item.hint.is_empty() {
        label.push('\t');
        label.push_str(&item.hint);
    }
    if !item.children.is_empty() {
        let submenu = Submenu::new(label, item.enabled);
        for child in &item.children {
            submenu
                .append(&*native_item(child, actions)?)
                .map_err(unavailable)?;
        }
        return Ok(Box::new(submenu));
    }
    // Native IDs remain unique when a state change rebuilds the menu
    // between the click and the next event-loop tick.
    let native: Box<dyn IsMenuItem> = if let Some(color) = item.group_color {
        let icon = group_icon(color, item.checked == Some(true))?;
        Box::new(IconMenuItem::new(label, item.enabled, Some(icon), None))
    } else if let Some(checked) = item.checked {
        Box::new(CheckMenuItem::new(label, item.enabled, checked, None))
    } else {
        Box::new(MenuItem::new(label, item.enabled, None))
    };
    actions.insert(native.id().clone(), item.action);
    Ok(native)
}

impl DesktopTray {
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        let routes = Arc::new(Routes {
            callback: Box::new(callback),
            #[cfg(target_os = "macos")]
            click_sequence: Default::default(),
            current: Mutex::new(Snapshot {
                gestures: TrayMenu::default().gestures,
                actions: HashMap::new(),
            }),
        });
        // The launcher can be hidden indefinitely. Dispatch on the platform
        // event instead of polling the menu channel on a repaint timer.
        let menu_routes = Arc::downgrade(&routes);
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if let Some(routes) = menu_routes.upgrade() {
                let selected = routes
                    .current
                    .lock()
                    .unwrap()
                    .actions
                    .get(event.id())
                    .copied();
                if let Some(action) = selected {
                    (routes.callback)(action);
                }
            }
        })));
        let mouse_routes = Arc::downgrade(&routes);
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button,
                button_state,
                ..
            } = event
            {
                let Some(routes) = mouse_routes.upgrade() else {
                    return;
                };
                let action = match (button, button_state) {
                    #[cfg(target_os = "macos")]
                    (MouseButton::Left, state) => left_click(&routes, state),
                    #[cfg(target_os = "linux")]
                    (MouseButton::Left, MouseButtonState::Up) => {
                        routes.current.lock().unwrap().gestures[0]
                    }
                    (MouseButton::Middle, MouseButtonState::Up) => {
                        routes.current.lock().unwrap().gestures[2]
                    }
                    _ => return,
                };
                if action != TrayAction::None {
                    (routes.callback)(action);
                }
            }
        }));
        Self {
            icon: None,
            appearance: TrayAppearance::Original,
            routes,
        }
    }
    fn native_menu(&mut self, model: TrayMenu) -> Result<Menu, TrayError> {
        let menu = Menu::new();
        let mut actions = HashMap::new();
        for item in &model.items {
            menu.append(&*native_item(item, &mut actions)?)
                .map_err(unavailable)?;
        }
        *self.routes.current.lock().unwrap() = Snapshot {
            actions,
            gestures: model.gestures,
        };
        Ok(menu)
    }
}
fn tray_icon_image(appearance: TrayAppearance) -> Result<Icon, TrayError> {
    let image = appearance.image().map_err(unavailable)?;
    let (w, h) = image.dimensions();
    Icon::from_rgba(image.into_raw(), w, h).map_err(unavailable)
}
impl TrayService for DesktopTray {
    fn install(&mut self) -> Result<(), TrayError> {
        let menu = self.native_menu(TrayMenu::default())?;
        let icon = tray_icon_image(self.appearance)?;
        self.icon = Some(
            TrayIconBuilder::new()
                .with_tooltip("RitsukageCapture")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_icon(icon)
                .build()
                .map_err(unavailable)?,
        );
        Ok(())
    }

    fn update_menu(&mut self, menu: TrayMenu) -> Result<(), TrayError> {
        let appearance = menu.appearance;
        let native = self.native_menu(menu)?;
        if let Some(icon) = &self.icon {
            icon.set_menu(Some(Box::new(native)));
            if appearance != self.appearance {
                if appearance != TrayAppearance::Hidden {
                    icon.set_icon(Some(tray_icon_image(appearance)?))
                        .map_err(unavailable)?;
                }
                icon.set_visible(appearance != TrayAppearance::Hidden)
                    .map_err(unavailable)?;
                self.appearance = appearance;
            }
        }
        Ok(())
    }

    fn dispatch(&self, action: TrayAction) -> Result<(), TrayError> {
        (self.routes.callback)(action);
        Ok(())
    }
}
