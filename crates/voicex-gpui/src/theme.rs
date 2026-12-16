use gpui_kit::{
    App, Hsla, Window,
    component::{Theme, ThemeMode},
    px, rgb, rgba,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn from_setting(value: &str) -> Self {
        match value {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn resolve(self, system: gpui_kit::WindowAppearance) -> ThemeMode {
        match self {
            Self::System => system.into(),
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }
}

/// Applies VoiceX's exact design system tokens (mirrored from `VoiceX/src/styles/variables.css`
/// and `VoiceX/src/App.vue`) on top of `gpui-component`'s active `Theme`.
///
/// - Dark mode: `#161719` sidebar, `#1b1c1f` page, `#232428` quiet card/panel,
///   `#2b2c31` popover/tertiary, `#4f8cff` accent blue, `rgba(255,255,255,0.06)` fields.
/// - Light mode: `#f4f4f6` sidebar, `#ffffff` page, `#f5f5f7` quiet card/panel,
///   `#ebebef` tertiary, `#2563eb` accent blue.
/// - Typography: `13px` base desktop density (`6px` control radius, `10px` card radius).
pub fn apply_voicex_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    Theme::change(mode, window, cx);

    // Button backgrounds come from resolved tokens, while labels use colors.
    // Commit both together so selected devices and primary actions stay legible.
    Theme::update(cx, |theme| configure(theme, mode));
}

fn configure(theme: &mut Theme, mode: ThemeMode) {
    // Match the one-pixel outline on VoiceX dropdowns. Keep the accent
    // border on focus without the toolkit's additional outer halo.
    theme.focus_ring = false;
    theme.font_size = px(13.0);
    theme.mono_font_size = px(12.0);
    theme.radius = px(6.0);
    theme.radius_lg = px(10.0);

    #[cfg(target_os = "windows")]
    {
        theme.font_family = "Segoe UI".into();
    }

    let c = &mut theme.colors;
    if mode.is_dark() {
        let bg_primary: Hsla = rgb(0x1b1c1f).into();
        let bg_secondary: Hsla = rgb(0x232428).into();
        let bg_tertiary: Hsla = rgb(0x2b2c31).into();
        let sidebar_bg: Hsla = rgb(0x161719).into();
        let text_primary: Hsla = rgba(0xffffffeb).into(); // 0.92
        let text_secondary: Hsla = rgba(0xffffff9e).into(); // 0.62
        let border_subtle: Hsla = rgba(0xffffff14).into(); // 0.08
        let field_bg: Hsla = rgba(0xffffff0f).into(); // 0.06
        let hover_bg: Hsla = rgba(0xffffff0f).into(); // 0.06
        let active_bg: Hsla = rgba(0xffffff1a).into(); // 0.10

        let accent: Hsla = rgb(0x4f8cff).into();
        let accent_hover: Hsla = rgb(0x6b9fff).into();
        let accent_active: Hsla = rgb(0x3b7cf0).into();
        let white: Hsla = rgb(0xffffff).into();

        let success: Hsla = rgb(0x34c759).into();
        let warning: Hsla = rgb(0xf5a524).into();
        let danger: Hsla = rgb(0xf87171).into();

        c.background = bg_primary;
        c.foreground = text_primary;
        c.muted = bg_tertiary;
        c.muted_foreground = text_secondary;
        c.border = border_subtle;
        c.input = rgba(0xffffff1a).into();
        c.ring = accent;
        c.caret = accent;
        c.selection = rgba(0x4f8cff4d).into();

        // Primary blue accent matching VoiceX
        c.primary = accent;
        c.primary_hover = accent_hover;
        c.primary_active = accent_active;
        c.primary_foreground = white;
        c.button_primary = accent;
        c.button_primary_hover = accent_hover;
        c.button_primary_active = accent_active;
        c.button_primary_foreground = white;

        // Quiet card / secondary surfaces
        c.secondary = bg_secondary;
        c.secondary_hover = bg_tertiary;
        c.secondary_active = active_bg;
        c.secondary_foreground = text_primary;
        c.button = field_bg;
        c.button_hover = active_bg;
        c.button_active = rgba(0xffffff24).into();
        c.button_foreground = text_primary;
        c.button_secondary = bg_tertiary;
        c.button_secondary_hover = rgba(0xffffff1c).into();
        c.button_secondary_active = rgba(0xffffff26).into();
        c.button_secondary_foreground = text_primary;

        // Accent hover for menu/list items
        c.accent = hover_bg;
        c.accent_foreground = text_primary;
        c.popover = bg_tertiary;
        c.popover_foreground = text_primary;
        c.group_box = bg_secondary;
        c.group_box_foreground = text_primary;

        // Sidebar (#161719)
        c.sidebar = sidebar_bg;
        c.sidebar_foreground = text_primary;
        c.sidebar_border = rgba(0xffffff0f).into();
        c.sidebar_accent = rgba(0xffffff12).into(); // 0.07
        c.sidebar_accent_foreground = text_primary;
        c.sidebar_primary = accent;
        c.sidebar_primary_foreground = white;

        // List / Switch / Slider / Progress
        c.list = bg_primary;
        c.list_hover = hover_bg;
        c.list_active = rgba(0x4f8cff26).into();
        c.list_active_border = accent;
        c.switch = rgba(0xffffff24).into();
        c.switch_thumb = white;
        c.slider_bar = accent;
        c.slider_thumb = white;
        c.progress_bar = accent;

        // Semantic status colors
        c.success = success;
        c.success_foreground = white;
        c.warning = warning;
        c.warning_foreground = rgb(0x161719).into();
        c.danger = danger;
        c.danger_foreground = white;
        c.button_danger = danger;
        c.button_danger_hover = rgb(0xd62d36).into();
        c.button_danger_active = rgb(0xb91c1c).into();
        c.button_danger_foreground = white;
        c.info = accent;
        c.info_foreground = white;
        c.link = accent;
        c.link_hover = accent_hover;
        c.scrollbar = rgba(0x00000000).into();
        c.scrollbar_thumb = rgba(0xffffff38).into();
        c.scrollbar_thumb_hover = rgba(0xffffff5c).into();
        c.overlay = rgba(0x00000080).into();
    } else {
        let bg_primary: Hsla = rgb(0xffffff).into();
        let bg_secondary: Hsla = rgb(0xf5f5f7).into();
        let bg_tertiary: Hsla = rgb(0xebebef).into();
        let sidebar_bg: Hsla = rgb(0xf4f4f6).into();
        let text_primary: Hsla = rgba(0x000000e0).into(); // 0.88
        let text_secondary: Hsla = rgba(0x00000099).into(); // 0.60
        let border_subtle: Hsla = rgba(0x0000001a).into(); // 0.10
        let hover_bg: Hsla = rgba(0x0000000a).into(); // 0.04
        let active_bg: Hsla = rgba(0x00000012).into(); // 0.07

        let accent: Hsla = rgb(0x2563eb).into();
        let accent_hover: Hsla = rgb(0x3b82f6).into();
        let accent_active: Hsla = rgb(0x1d4ed8).into();
        let white: Hsla = rgb(0xffffff).into();

        c.background = bg_primary;
        c.foreground = text_primary;
        c.muted = bg_tertiary;
        c.muted_foreground = text_secondary;
        c.border = border_subtle;
        c.input = rgb(0xe0e0e6).into();
        c.ring = accent;
        c.caret = accent;
        c.selection = rgba(0x2563eb33).into();

        c.primary = accent;
        c.primary_hover = accent_hover;
        c.primary_active = accent_active;
        c.primary_foreground = white;
        c.button_primary = accent;
        c.button_primary_hover = accent_hover;
        c.button_primary_active = accent_active;
        c.button_primary_foreground = white;

        c.secondary = bg_secondary;
        c.secondary_hover = bg_tertiary;
        c.secondary_active = active_bg;
        c.secondary_foreground = text_primary;
        c.button = bg_primary;
        c.button_hover = hover_bg;
        c.button_active = active_bg;
        c.button_foreground = text_primary;
        c.button_secondary = bg_tertiary;
        c.button_secondary_foreground = text_primary;

        c.accent = hover_bg;
        c.accent_foreground = text_primary;
        c.popover = bg_primary;
        c.popover_foreground = text_primary;
        c.group_box = bg_secondary;
        c.group_box_foreground = text_primary;

        c.sidebar = sidebar_bg;
        c.sidebar_foreground = text_primary;
        c.sidebar_border = rgba(0x00000012).into();
        c.sidebar_accent = active_bg;
        c.sidebar_accent_foreground = text_primary;
        c.sidebar_primary = accent;
        c.sidebar_primary_foreground = white;

        c.list = bg_primary;
        c.list_hover = hover_bg;
        c.list_active = rgba(0x2563eb1a).into();
        c.list_active_border = accent;
        c.switch = rgba(0x00000024).into();
        c.switch_thumb = white;
        c.slider_bar = accent;
        c.slider_thumb = white;
        c.progress_bar = accent;

        c.success = rgb(0x16a34a).into();
        c.success_foreground = white;
        c.warning = rgb(0xd97706).into();
        c.warning_foreground = white;
        c.danger = rgb(0xdc2626).into();
        c.danger_foreground = white;
        c.button_danger = rgb(0xdc2626).into();
        c.button_danger_hover = rgb(0xb91c1c).into();
        c.button_danger_active = rgb(0x991b1b).into();
        c.button_secondary_hover = rgb(0xe5e7eb).into();
        c.button_secondary_active = rgb(0xd1d5db).into();
        c.button_danger_foreground = white;
        c.info = accent;
        c.info_foreground = white;
        c.link = accent;
        c.link_hover = accent_hover;
        c.scrollbar = rgba(0x00000000).into();
        c.scrollbar_thumb = rgba(0x00000038).into();
        c.scrollbar_thumb_hover = rgba(0x00000059).into();
        c.overlay = rgba(0x00000050).into();
    }
}

#[cfg(test)]
mod tests {
    use super::{Appearance, ThemeMode};
    use gpui_kit::WindowAppearance;

    #[test]
    fn only_system_theme_tracks_appearance_changes() {
        for (setting, light, dark) in [
            ("system", ThemeMode::Light, ThemeMode::Dark),
            ("light", ThemeMode::Light, ThemeMode::Light),
            ("dark", ThemeMode::Dark, ThemeMode::Dark),
        ] {
            let theme = Appearance::from_setting(setting);
            assert_eq!(theme.key(), setting);
            assert_eq!(theme.resolve(WindowAppearance::Light), light);
            assert_eq!(theme.resolve(WindowAppearance::VibrantDark), dark);
        }
    }
}
