//! The icon in the system tray: left click opens Dicte, right click shows a small menu.

use anyhow::{anyhow, Result};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug)]
pub enum TrayAction {
    Open,
    Quit,
}

pub struct Tray {
    _icon: TrayIcon,
    open: MenuItem,
    quit: MenuItem,
}

impl Tray {
    /// `on_action` may be called from any thread.
    pub fn new(
        main: &crate::MainWindow,
        open_label: &str,
        quit_label: &str,
        on_action: impl Fn(TrayAction) + Send + Sync + Clone + 'static,
    ) -> Result<Tray> {
        let pixels = main.get_app_icon().to_rgba8().ok_or_else(|| anyhow!("the application icon has no pixels"))?;
        let icon = Icon::from_rgba(pixels.as_bytes().to_vec(), pixels.width(), pixels.height())?;

        let open = MenuItem::new(open_label, true, None);
        let quit = MenuItem::new(quit_label, true, None);
        let menu = Menu::new();
        menu.append(&open)?;
        menu.append(&quit)?;

        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("Dicte")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;

        let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
        let on_menu = on_action.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if event.id == open_id {
                on_menu(TrayAction::Open);
            } else if event.id == quit_id {
                on_menu(TrayAction::Quit);
            }
        }));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                on_action(TrayAction::Open);
            }
        }));

        Ok(Tray { _icon: tray, open, quit })
    }

    pub fn set_labels(&self, open: &str, quit: &str) {
        self.open.set_text(open);
        self.quit.set_text(quit);
    }
}
