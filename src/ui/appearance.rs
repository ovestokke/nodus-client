//! Device-local appearance preference and the matching GPUI component roles.
use super::{Palette, workspace_chrome::Chrome};
use gpui::{App, Global, Window, px, rgb};
use gpui_component::theme::{Theme, ThemeMode};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Choice {
    #[default]
    System,
    Light,
    Dark,
    Catppuccin,
    Nord,
    Dracula,
}

impl Choice {
    pub const ALL: [Self; 6] = [
        Self::System,
        Self::Light,
        Self::Dark,
        Self::Catppuccin,
        Self::Nord,
        Self::Dracula,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::Catppuccin => "Catppuccin Mocha",
            Self::Nord => "Nord",
            Self::Dracula => "Dracula",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Catppuccin => "catppuccin",
            Self::Nord => "nord",
            Self::Dracula => "dracula",
        }
    }
    fn effective(self, dark: bool) -> Self {
        match self {
            Self::System if dark => Self::Dark,
            Self::System => Self::Light,
            other => other,
        }
    }
    pub fn chrome(self, system_dark: bool) -> Chrome {
        let (paper, panel, rule, ink, muted, accent, error, selected, hover) =
            match self.effective(system_dark) {
                Self::Light => (
                    0xfdfdff, 0xf0f1f6, 0xd6d9e4, 0x252837, 0x596176, 0x5140a1, 0x9c3222, 0xe6e3f6,
                    0xe7e9f2,
                ),
                Self::Dark => (
                    0x232731, 0x1d212a, 0x3c4353, 0xecedf5, 0xaeb5c8, 0xbdb4ff, 0xffb39e, 0x343250,
                    0x2b3140,
                ),
                Self::Catppuccin => (
                    0x252537, 0x1e1e2e, 0x45475a, 0xcdd6f4, 0xa6adc8, 0xcba6f7, 0xf38ba8, 0x41354e,
                    0x313244,
                ),
                Self::Nord => (
                    0x3b4252, 0x343b49, 0x4c566a, 0xeceff4, 0xc1cad9, 0x88c0d0, 0xf4a2ac, 0x425668,
                    0x434c5e,
                ),
                Self::Dracula => (
                    0x303241, 0x282a36, 0x4c4f65, 0xf8f8f2, 0xbfc0d4, 0xbd93f9, 0xff9b9b, 0x473956,
                    0x393b4f,
                ),
                Self::System => unreachable!(),
            };
        Chrome {
            palette: Palette {
                paper,
                panel,
                rule,
                ink,
                muted,
                accent,
                error,
            },
            selected,
            hover,
        }
    }
}

struct Preference(Choice);
impl Global for Preference {}

fn path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".config"))
        })
        .map(|p| p.join("nodus-desktop/theme"))
}

fn load(path: &Path) -> Choice {
    let mut value = String::new();
    if fs::File::open(path)
        .and_then(|f| f.take(65).read_to_string(&mut value))
        .is_err()
        || value.len() > 64
    {
        return Choice::System;
    }
    Choice::ALL
        .into_iter()
        .find(|item| item.key() == value.trim())
        .unwrap_or_default()
}

fn save(path: &Path, choice: Choice) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing config directory"))?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(file, "{}", choice.key())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    fs::File::open(dir)?.sync_all()
}

pub(super) fn choice(cx: &App) -> Choice {
    cx.try_global::<Preference>()
        .map_or(Choice::System, |p| p.0)
}

pub(super) fn initialize(window: &mut Window, cx: &mut App) {
    if !cx.has_global::<Preference>() {
        cx.set_global(Preference(path().as_deref().map(load).unwrap_or_default()));
    }
    apply(window, cx);
}

pub(super) fn select(choice: Choice, window: &mut Window, cx: &mut App) -> io::Result<()> {
    cx.set_global(Preference(choice));
    apply(window, cx);
    save(
        &path().ok_or_else(|| io::Error::other("No XDG config directory"))?,
        choice,
    )
}

pub(super) fn apply(window: &mut Window, cx: &mut App) {
    let choice = choice(cx);
    let effective = choice.effective(ThemeMode::from(window.appearance()).is_dark());
    Theme::change(
        if effective == Choice::Light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        },
        None,
        cx,
    );
    let chrome = effective.chrome(false);
    let p = chrome.palette;
    let (paper, panel, rule, ink, muted, accent, hover, selected) = (
        rgb(p.paper).into(),
        rgb(p.panel).into(),
        rgb(p.rule).into(),
        rgb(p.ink).into(),
        rgb(p.muted).into(),
        rgb(p.accent).into(),
        rgb(chrome.hover).into(),
        rgb(chrome.selected).into(),
    );
    let theme = Theme::global_mut(cx);
    theme.radius = px(5.);
    theme.shadow = false;
    theme.font_family = "Roboto".into();
    theme.background = paper;
    theme.foreground = ink;
    theme.border = rule;
    theme.input = rule;
    theme.muted = panel;
    theme.muted_foreground = muted;
    theme.popover = paper;
    theme.popover_foreground = ink;
    theme.caret = accent;
    theme.ring = accent;
    theme.selection = selected;
    theme.accent = selected;
    theme.accent_foreground = ink;
    theme.primary = accent;
    theme.primary_hover = accent;
    theme.primary_active = accent;
    theme.primary_foreground = rgb(if effective == Choice::Light {
        0xffffff
    } else {
        p.panel
    })
    .into();
    theme.secondary = panel;
    theme.secondary_hover = hover;
    theme.secondary_active = selected;
    theme.secondary_foreground = ink;
    theme.list = paper;
    theme.list_hover = hover;
    theme.list_active = selected;
    theme.list_active_border = accent;
    theme.sidebar = panel;
    theme.sidebar_foreground = ink;
    theme.sidebar_border = rule;
    theme.link = accent;
    theme.danger = rgb(p.error).into();
    window.refresh();
}

#[cfg(test)]
#[test]
fn preference_roundtrip_and_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("prefs/theme");
    assert_eq!(load(&path), Choice::System);
    for choice in Choice::ALL {
        save(&path, choice).unwrap();
        assert_eq!(load(&path), choice);
    }
    fs::write(&path, "not-a-theme").unwrap();
    assert_eq!(load(&path), Choice::System);
    fs::write(&path, [0xff]).unwrap();
    assert_eq!(load(&path), Choice::System);
    assert_eq!(Choice::System.effective(true), Choice::Dark);
    assert_eq!(Choice::System.effective(false), Choice::Light);
    assert_eq!(Choice::Nord.effective(false), Choice::Nord);
}
