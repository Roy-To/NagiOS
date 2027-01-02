use crate::desktop_chrome::{draw_top_bar, draw_window};
use crate::ui::{Painter, Rect};
use libnagi::{
    InputEvent, INPUT_EVENT_KEY, INPUT_KEY_DOWN, INPUT_KEY_ENTER, INPUT_KEY_SPACE, INPUT_KEY_TAB,
    INPUT_KEY_UP,
};
use nagi_localization::Locale;
use nagi_ui::ThemeMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AppId {
    Notes,
    // Product client features make these identities available to C3's
    // signed-package launch adapter. Release tiles are added below only for
    // the matching product feature.
    #[cfg(any(
        all(linux_task24_calendar_app, not(nagi_release_build)),
        feature = "linux-calendar-app"
    ))]
    Calendar,
    #[cfg(any(nagi_release_build, feature = "linux-files-desktop"))]
    Files,
    #[cfg(any(linux_task24_settings, feature = "linux-settings-surface"))]
    Settings,
    #[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
    Terminal,
    #[cfg(all(nagi_release_build, feature = "linux-home-app"))]
    Home,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShellFocus {
    App(AppId),
    #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
    DevelopmentServo,
    Logout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShellAction {
    Redraw,
    Launch(AppId),
    #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
    LaunchDevelopmentServo,
    Logout,
    Ignored,
}

pub(super) struct ShellModel {
    focus: ShellFocus,
    locale: Locale,
    theme: ThemeMode,
    #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
    development_servo_available: bool,
    #[cfg(nagi_release_build)]
    pointer: Option<(u16, u16)>,
    #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
    settings: bool,
}

#[cfg(any(
    all(linux_task24_settings, not(nagi_release_build)),
    all(nagi_release_build, feature = "linux-settings-surface")
))]
#[cfg(any(
    all(linux_task24_calendar_app, not(nagi_release_build)),
    all(nagi_release_build, feature = "linux-calendar-app")
))]
const SETTINGS_TILE: Rect = Rect::new(216, 24, 96, 70);
#[cfg(all(
    any(
        all(linux_task24_settings, not(nagi_release_build)),
        all(nagi_release_build, feature = "linux-settings-surface")
    ),
    not(any(
        all(linux_task24_calendar_app, not(nagi_release_build)),
        all(nagi_release_build, feature = "linux-calendar-app")
    ))
))]
const SETTINGS_TILE: Rect = Rect::new(8, 24, 145, 70);
#[cfg(any(
    all(linux_task24_calendar_app, not(nagi_release_build)),
    all(nagi_release_build, feature = "linux-calendar-app")
))]
const CALENDAR_TILE: Rect = Rect::new(8, 24, 96, 70);
#[cfg(any(
    all(linux_task24_calendar_app, not(nagi_release_build)),
    all(nagi_release_build, feature = "linux-calendar-app")
))]
const NOTES_TILE: Rect = Rect::new(112, 24, 96, 70);
#[cfg(any(nagi_release_build, feature = "linux-files-desktop"))]
const FILES_TILE: Rect = Rect::new(112, 104, 96, 70);
#[cfg(not(any(
    all(linux_task24_calendar_app, not(nagi_release_build)),
    all(nagi_release_build, feature = "linux-calendar-app")
)))]
const NOTES_TILE: Rect = Rect::new(167, 24, 145, 70);
#[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
const TERMINAL_TILE: Rect = Rect::new(216, 104, 96, 70);
#[cfg(all(nagi_release_build, feature = "linux-home-app"))]
const HOME_TILE: Rect = Rect::new(8, 104, 96, 70);
#[cfg(all(nagi_dev_servo_media, nagi_release_build))]
const DEVELOPMENT_SERVO_TILE: Rect = Rect::new(8, 176, 96, 22);
const LOGOUT_BUTTON: Rect = Rect::new(244, 1, 74, 18);

#[cfg(any(test, nagi_release_build))]
fn visible_routes() -> Vec<(AppId, Rect)> {
    let mut routes = vec![(AppId::Notes, NOTES_TILE)];
    #[cfg(any(
        all(linux_task24_calendar_app, not(nagi_release_build)),
        all(nagi_release_build, feature = "linux-calendar-app")
    ))]
    routes.push((AppId::Calendar, CALENDAR_TILE));
    #[cfg(any(nagi_release_build, feature = "linux-files-desktop"))]
    routes.push((AppId::Files, FILES_TILE));
    #[cfg(all(nagi_release_build, feature = "linux-settings-surface"))]
    routes.push((AppId::Settings, SETTINGS_TILE));
    #[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
    routes.push((AppId::Terminal, TERMINAL_TILE));
    #[cfg(all(nagi_release_build, feature = "linux-home-app"))]
    routes.push((AppId::Home, HOME_TILE));
    routes
}

impl ShellModel {
    pub(super) const fn new(locale: Locale) -> Self {
        Self {
            focus: ShellFocus::App(AppId::Notes),
            locale,
            theme: ThemeMode::Light,
            #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
            development_servo_available: false,
            #[cfg(nagi_release_build)]
            pointer: None,
            #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
            settings: false,
        }
    }

    #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
    pub(super) fn enable_development_servo(&mut self) {
        self.development_servo_available = true;
    }

    pub(super) fn locale(&self) -> Locale {
        self.locale
    }

    #[cfg(any(
        all(linux_task24_settings, not(nagi_release_build)),
        all(nagi_release_build, feature = "linux-settings-surface")
    ))]
    pub(super) fn apply_preferences(
        &mut self,
        preferences: crate::settings_store::preferences::Preferences,
    ) {
        self.locale = preferences.locale;
        self.theme = preferences.theme;
        #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
        {
            self.settings = true;
        }
    }

    pub(super) fn on_key(&mut self, event: InputEvent) -> ShellAction {
        if event.event_type != INPUT_EVENT_KEY || event.value != 1 {
            return ShellAction::Ignored;
        }
        match event.code {
            INPUT_KEY_TAB | INPUT_KEY_UP | INPUT_KEY_DOWN => {
                let order = [
                    ShellFocus::App(AppId::Notes),
                    #[cfg(any(
                        all(linux_task24_calendar_app, not(nagi_release_build)),
                        all(nagi_release_build, feature = "linux-calendar-app")
                    ))]
                    ShellFocus::App(AppId::Calendar),
                    #[cfg(any(nagi_release_build, feature = "linux-files-desktop"))]
                    ShellFocus::App(AppId::Files),
                    #[cfg(any(
                        all(linux_task24_settings, not(nagi_release_build)),
                        all(nagi_release_build, feature = "linux-settings-surface")
                    ))]
                    ShellFocus::App(AppId::Settings),
                    #[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
                    ShellFocus::App(AppId::Terminal),
                    // Last, so the way to every other app stays the same.
                    #[cfg(all(nagi_release_build, feature = "linux-home-app"))]
                    ShellFocus::App(AppId::Home),
                    #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
                    ShellFocus::DevelopmentServo,
                    ShellFocus::Logout,
                ];
                let current = order
                    .iter()
                    .position(|focus| *focus == self.focus)
                    .unwrap_or(0);
                let step = if event.code == INPUT_KEY_UP {
                    order.len() - 1
                } else {
                    1
                };
                let mut next = current;
                for _ in 0..order.len() {
                    next = (next + step) % order.len();
                    #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
                    if order[next] == ShellFocus::DevelopmentServo
                        && !self.development_servo_available
                    {
                        continue;
                    }
                    #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
                    if order[next] == ShellFocus::App(AppId::Settings) && !self.settings {
                        continue;
                    }
                    break;
                }
                self.focus = order[next];
                ShellAction::Redraw
            }
            INPUT_KEY_ENTER | INPUT_KEY_SPACE => match self.focus {
                ShellFocus::App(app) => ShellAction::Launch(app),
                #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
                ShellFocus::DevelopmentServo => ShellAction::LaunchDevelopmentServo,
                ShellFocus::Logout => ShellAction::Logout,
            },
            _ => ShellAction::Ignored,
        }
    }

    #[cfg(nagi_release_build)]
    pub(super) fn pointer_motion(&mut self, x: u16, y: u16) -> ShellAction {
        if self.pointer.replace((x, y)) == Some((x, y)) {
            ShellAction::Ignored
        } else {
            ShellAction::Redraw
        }
    }

    #[cfg(nagi_release_build)]
    pub(super) fn pointer_button(
        &mut self,
        button: u16,
        pressed: bool,
        x: u16,
        y: u16,
    ) -> ShellAction {
        if button != 1 || !pressed {
            return ShellAction::Ignored;
        }
        let point = (i32::from(x), i32::from(y));
        if LOGOUT_BUTTON.contains(point.0, point.1) {
            return ShellAction::Logout;
        }
        #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
        if self.development_servo_available && DEVELOPMENT_SERVO_TILE.contains(point.0, point.1) {
            self.focus = ShellFocus::DevelopmentServo;
            return ShellAction::LaunchDevelopmentServo;
        }
        if let Some((app, _)) = visible_routes()
            .into_iter()
            .find(|(_, rect)| rect.contains(point.0, point.1))
        {
            self.focus = ShellFocus::App(app);
            ShellAction::Launch(app)
        } else {
            ShellAction::Ignored
        }
    }

    pub(super) fn render(&self, painter: &mut Painter<'_>) {
        draw_top_bar(painter, self.theme, self.locale);
        #[cfg(any(
            all(linux_task24_calendar_app, not(nagi_release_build)),
            all(nagi_release_build, feature = "linux-calendar-app")
        ))]
        draw_window(
            painter,
            CALENDAR_TILE,
            nagi_localization::text(self.locale, "calendar.title").as_bytes(),
            self.focus == ShellFocus::App(AppId::Calendar),
            self.theme,
        );
        draw_window(
            painter,
            NOTES_TILE,
            nagi_localization::text(self.locale, "desktop.notes.title").as_bytes(),
            self.focus == ShellFocus::App(AppId::Notes),
            self.theme,
        );
        #[cfg(all(
            target_os = "linux",
            target_arch = "x86_64",
            feature = "linux-files-desktop",
            not(nagi_release_build)
        ))]
        draw_window(
            painter,
            FILES_TILE,
            nagi_localization::text(self.locale, "desktop.files.title").as_bytes(),
            self.focus == ShellFocus::App(AppId::Files),
            self.theme,
        );
        #[cfg(nagi_release_build)]
        draw_window(
            painter,
            FILES_TILE,
            nagi_localization::text(self.locale, "desktop.files.title").as_bytes(),
            self.focus == ShellFocus::App(AppId::Files),
            self.theme,
        );
        draw_window(
            painter,
            LOGOUT_BUTTON,
            nagi_localization::text(self.locale, "desktop.shell.logout").as_bytes(),
            self.focus == ShellFocus::Logout,
            self.theme,
        );
        #[cfg(all(nagi_release_build, feature = "linux-settings-surface"))]
        draw_window(
            painter,
            SETTINGS_TILE,
            nagi_localization::text(self.locale, "desktop.settings.title").as_bytes(),
            self.focus == ShellFocus::App(AppId::Settings),
            self.theme,
        );
        #[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
        draw_window(
            painter,
            TERMINAL_TILE,
            nagi_localization::text(self.locale, "desktop.terminal.title").as_bytes(),
            self.focus == ShellFocus::App(AppId::Terminal),
            self.theme,
        );
        #[cfg(all(nagi_release_build, feature = "linux-home-app"))]
        draw_window(
            painter,
            HOME_TILE,
            nagi_localization::text(self.locale, "desktop.home.title").as_bytes(),
            self.focus == ShellFocus::App(AppId::Home),
            self.theme,
        );
        #[cfg(all(linux_task24_settings, not(nagi_release_build)))]
        if self.settings {
            draw_window(
                painter,
                SETTINGS_TILE,
                nagi_localization::text(self.locale, "desktop.settings.title").as_bytes(),
                self.focus == ShellFocus::App(AppId::Settings),
                self.theme,
            );
        }
        #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
        if self.development_servo_available {
            draw_window(
                painter,
                DEVELOPMENT_SERVO_TILE,
                b"Servo (Dev)",
                self.focus == ShellFocus::DevelopmentServo,
                self.theme,
            );
        }
        #[cfg(nagi_release_build)]
        if let Some((x, y)) = self.pointer {
            let (x, y) = (i32::from(x), i32::from(y));
            painter.fill(Rect::new(x - 1, y - 1, 7, 3), 0);
            painter.fill(Rect::new(x - 1, y - 1, 3, 7), 0);
            painter.fill(Rect::new(x, y, 5, 1), 0x00ff_ffff);
            painter.fill(Rect::new(x, y, 1, 5), 0x00ff_ffff);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_chrome::FOCUS;

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent {
            event_type: INPUT_EVENT_KEY,
            code,
            value,
        }
    }

    #[cfg(all(nagi_release_build, feature = "linux-home-app"))]
    #[test]
    fn home_has_a_free_place_and_notes_is_still_selected_first() {
        let mut tiles = visible_routes();
        let (last, home) = tiles.pop().expect("Home is the last tile");
        assert_eq!(last, AppId::Home);
        assert!(home.y + home.height <= 200);
        for (app, tile) in tiles {
            assert!(
                home.x + home.width <= tile.x
                    || tile.x + tile.width <= home.x
                    || tile.y + tile.height <= home.y,
                "{app:?}"
            );
        }
        let mut model = ShellModel::new(Locale::JaJp);
        let enter = key(INPUT_KEY_ENTER, 1);
        assert_eq!(model.on_key(enter), ShellAction::Launch(AppId::Notes));
        let (x, y) = (home.x as u16, home.y as u16);
        assert_eq!(model.pointer_button(1, false, x, y), ShellAction::Ignored);
        assert_eq!(
            model.pointer_button(1, true, x, y),
            ShellAction::Launch(AppId::Home)
        );
        for (locale, title) in [(Locale::EnUs, "Home"), (Locale::JaJp, "ホーム")] {
            assert_eq!(nagi_localization::text(locale, "desktop.home.title"), title);
        }
    }

    #[cfg(nagi_release_build)]
    #[test]
    fn sign_out_activates_on_a_primary_press_inside_its_button() {
        let mut model = ShellModel::new(Locale::EnUs);
        let x = LOGOUT_BUTTON.x as u16;
        let y = LOGOUT_BUTTON.y as u16;
        assert_eq!(model.pointer_button(1, false, x, y), ShellAction::Ignored);
        assert_eq!(model.pointer_button(2, true, x, y), ShellAction::Ignored);
        assert_eq!(
            model.pointer_button(1, true, x - 1, y),
            ShellAction::Ignored
        );
        assert_eq!(model.pointer_button(1, true, x, y), ShellAction::Logout);
    }

    #[cfg(all(nagi_dev_servo_media, nagi_release_build))]
    #[test]
    fn servo_tile_requires_verified_media_for_pointer_and_keyboard_launch() {
        let mut model = ShellModel::new(Locale::EnUs);
        let x = DEVELOPMENT_SERVO_TILE.x as u16;
        let y = DEVELOPMENT_SERVO_TILE.y as u16;
        assert_eq!(model.pointer_button(1, true, x, y), ShellAction::Ignored);
        model.on_key(key(INPUT_KEY_UP, 1));
        model.on_key(key(INPUT_KEY_UP, 1));
        assert_ne!(
            model.on_key(key(INPUT_KEY_ENTER, 1)),
            ShellAction::LaunchDevelopmentServo
        );

        model.focus = ShellFocus::App(AppId::Notes);
        model.enable_development_servo();
        model.on_key(key(INPUT_KEY_UP, 1));
        model.on_key(key(INPUT_KEY_UP, 1));
        assert_eq!(
            model.on_key(key(INPUT_KEY_ENTER, 1)),
            ShellAction::LaunchDevelopmentServo
        );
        assert_eq!(model.pointer_button(1, false, x, y), ShellAction::Ignored);
        assert_eq!(
            model.pointer_button(1, true, x, y),
            ShellAction::LaunchDevelopmentServo
        );
        assert!(visible_routes()
            .iter()
            .all(|(_, tile)| tile.y + tile.height <= DEVELOPMENT_SERVO_TILE.y));
    }

    #[test]
    fn tiles_stay_on_screen_and_apart() {
        let mut tiles: Vec<Rect> = visible_routes().iter().map(|(_, tile)| *tile).collect();
        tiles.push(LOGOUT_BUTTON);
        for (index, tile) in tiles.iter().enumerate() {
            assert!(tile.x >= 0 && tile.x + tile.width <= 320);
            assert!(tile.y >= 0 && tile.y + tile.height <= 200);
            for other in &tiles[index + 1..] {
                assert!(
                    tile.x + tile.width <= other.x
                        || other.x + other.width <= tile.x
                        || tile.y + tile.height <= other.y
                        || other.y + other.height <= tile.y
                );
            }
        }
    }

    #[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
    #[test]
    fn terminal_has_the_same_name_in_both_languages() {
        for locale in [Locale::EnUs, Locale::JaJp] {
            assert_eq!(
                nagi_localization::text(locale, "desktop.terminal.title"),
                "Terminal"
            );
        }
    }

    #[test]
    fn focus_cycles_and_only_key_press_activates() {
        let mut model = ShellModel::new(Locale::EnUs);
        assert_eq!(model.on_key(key(INPUT_KEY_ENTER, 0)), ShellAction::Ignored);
        assert_eq!(model.on_key(key(INPUT_KEY_ENTER, 2)), ShellAction::Ignored);
        assert_eq!(
            model.on_key(key(INPUT_KEY_ENTER, 1)),
            ShellAction::Launch(AppId::Notes)
        );
        let routes = visible_routes();
        for (app, _) in routes.iter().skip(1) {
            assert_eq!(model.on_key(key(INPUT_KEY_TAB, 1)), ShellAction::Redraw);
            assert_eq!(
                model.on_key(key(INPUT_KEY_SPACE, 1)),
                ShellAction::Launch(*app)
            );
        }
        assert_eq!(model.on_key(key(INPUT_KEY_TAB, 1)), ShellAction::Redraw);
        assert_eq!(model.on_key(key(INPUT_KEY_SPACE, 1)), ShellAction::Logout);
        assert_eq!(model.on_key(key(INPUT_KEY_UP, 1)), ShellAction::Redraw);
        assert_eq!(
            model.on_key(key(INPUT_KEY_ENTER, 1)),
            ShellAction::Launch(routes.last().expect("Notes route exists").0)
        );
    }

    #[cfg(all(nagi_release_build, feature = "linux-settings-surface"))]
    #[test]
    fn saved_settings_change_the_language_and_theme_but_not_the_focus() {
        let render = |model: &ShellModel| {
            let mut pixels = vec![0; 320 * 200];
            model.render(&mut Painter::new(&mut pixels));
            pixels
        };
        let mut model = ShellModel::new(Locale::EnUs);
        model.on_key(key(INPUT_KEY_TAB, 1));
        let focus = model.focus;
        let mut seen = vec![render(&model)];
        for (locale, theme) in [
            (Locale::EnUs, ThemeMode::Dark),
            (Locale::JaJp, ThemeMode::Dark),
            (Locale::JaJp, ThemeMode::Light),
        ] {
            model.apply_preferences(crate::settings_store::preferences::Preferences {
                locale,
                theme,
            });
            assert_eq!(model.locale(), locale);
            assert_eq!(model.focus, focus);
            let pixels = render(&model);
            assert!(!seen.contains(&pixels));
            seen.push(pixels);
        }
    }

    #[cfg(nagi_release_build)]
    #[test]
    fn desktop_pointer_opens_the_visible_tile_only_on_primary_press() {
        let mut model = ShellModel::new(Locale::EnUs);
        let x = NOTES_TILE.x as u16;
        let y = NOTES_TILE.y as u16;
        assert_eq!(model.pointer_button(1, false, x, y), ShellAction::Ignored);
        assert_eq!(model.pointer_button(2, true, x, y), ShellAction::Ignored);
        assert_eq!(model.pointer_button(1, true, 0, 0), ShellAction::Ignored);
        assert_eq!(
            model.pointer_button(1, true, x, y),
            ShellAction::Launch(AppId::Notes)
        );
        assert_eq!(
            model.on_key(InputEvent {
                event_type: INPUT_EVENT_KEY,
                code: INPUT_KEY_ENTER,
                value: 1
            }),
            ShellAction::Launch(AppId::Notes)
        );
    }

    #[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
    #[test]
    fn terminal_tile_accepts_primary_pointer_press() {
        let mut model = ShellModel::new(Locale::EnUs);
        let x = TERMINAL_TILE.x as u16;
        let y = TERMINAL_TILE.y as u16;
        assert_eq!(model.pointer_button(1, false, x, y), ShellAction::Ignored);
        assert_eq!(model.pointer_button(2, true, x, y), ShellAction::Ignored);
        assert_eq!(
            model.pointer_button(1, true, x, y),
            ShellAction::Launch(AppId::Terminal)
        );
    }

    #[cfg(all(nagi_release_build, feature = "linux-terminal-app"))]
    #[test]
    fn keyboard_can_focus_and_launch_terminal_without_a_pointer() {
        for locale in [Locale::EnUs, Locale::JaJp] {
            let mut model = ShellModel::new(locale);
            let tabs = visible_routes()
                .iter()
                .position(|(app, _)| *app == AppId::Terminal)
                .expect("the release has a Terminal route");
            assert!(tabs > 0);
            for _ in 0..tabs {
                assert_eq!(model.on_key(key(INPUT_KEY_TAB, 1)), ShellAction::Redraw);
            }
            assert_eq!(
                model.on_key(key(INPUT_KEY_ENTER, 1)),
                ShellAction::Launch(AppId::Terminal)
            );
        }
    }

    #[test]
    fn focus_border_follows_the_selected_tile() {
        let mut model = ShellModel::new(Locale::EnUs);
        let mut pixels = vec![0; 320 * 200];
        let corner = |rect: Rect| (rect.y * 320 + rect.x) as usize;
        let routes = visible_routes();
        model.render(&mut Painter::new(&mut pixels));
        assert_eq!(pixels[corner(routes[0].1)], FOCUS);
        assert_ne!(pixels[corner(LOGOUT_BUTTON)], FOCUS);
        for (_, rect) in routes.iter().skip(1) {
            model.on_key(key(INPUT_KEY_DOWN, 1));
            model.render(&mut Painter::new(&mut pixels));
            assert_eq!(pixels[corner(*rect)], FOCUS);
            assert_ne!(pixels[corner(routes[0].1)], FOCUS);
        }
        model.on_key(key(INPUT_KEY_DOWN, 1));
        model.render(&mut Painter::new(&mut pixels));
        assert_eq!(pixels[corner(LOGOUT_BUTTON)], FOCUS);
        assert_ne!(
            pixels[corner(routes.last().expect("Notes route exists").1)],
            FOCUS
        );
    }
}
