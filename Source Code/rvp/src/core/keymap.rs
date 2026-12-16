use serde::{Deserialize, Serialize};

use crate::core::command::{Command, SeekMode, SPEED_STEP, VOLUME_STEP};
use crate::core::state::PlayerState;

/// Subtitle delay step for the Z / X keys (seconds).
pub const SUB_DELAY_STEP: f64 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        shift: false,
        alt: false,
    };
    pub const SHIFT: Self = Self {
        ctrl: false,
        shift: true,
        alt: false,
    };
    pub const CTRL: Self = Self {
        ctrl: true,
        shift: false,
        alt: false,
    };
}

/// Platform-independent logical keys mapped from Win32 virtual keys or test pipe names.
/// Letter, digit and punctuation keys are matched by their PHYSICAL position (scan code), so the
/// shortcuts work the same on a Persian (or any other) keyboard layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCode {
    Space,
    Enter,
    Escape,
    Backspace,
    Tab,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    F1,
    F11,
    BracketLeft,
    BracketRight,
    Comma,
    Period,
    Slash,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    A,
    C,
    F,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    R,
    T,
    V,
    W,
    X,
    Z,
    MediaPlayPause,
    MediaNext,
    MediaPrev,
}

const DIGITS: [KeyCode; 10] = [
    KeyCode::Digit0,
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
];

impl KeyCode {
    pub fn display_name(self) -> &'static str {
        match self {
            KeyCode::Space => "Space",
            KeyCode::Enter => "Enter",
            KeyCode::Escape => "Esc",
            KeyCode::Backspace => "Backspace",
            KeyCode::Tab => "Tab",
            KeyCode::Left => "Left",
            KeyCode::Right => "Right",
            KeyCode::Up => "Up",
            KeyCode::Down => "Down",
            KeyCode::PageUp => "PageUp",
            KeyCode::PageDown => "PageDown",
            KeyCode::Home => "Home",
            KeyCode::End => "End",
            KeyCode::F1 => "F1",
            KeyCode::F11 => "F11",
            KeyCode::BracketLeft => "[",
            KeyCode::BracketRight => "]",
            KeyCode::Comma => ",",
            KeyCode::Period => ".",
            KeyCode::Slash => "/",
            KeyCode::Digit0 => "0",
            KeyCode::Digit1 => "1",
            KeyCode::Digit2 => "2",
            KeyCode::Digit3 => "3",
            KeyCode::Digit4 => "4",
            KeyCode::Digit5 => "5",
            KeyCode::Digit6 => "6",
            KeyCode::Digit7 => "7",
            KeyCode::Digit8 => "8",
            KeyCode::Digit9 => "9",
            KeyCode::A => "A",
            KeyCode::C => "C",
            KeyCode::F => "F",
            KeyCode::J => "J",
            KeyCode::K => "K",
            KeyCode::L => "L",
            KeyCode::M => "M",
            KeyCode::N => "N",
            KeyCode::O => "O",
            KeyCode::P => "P",
            KeyCode::R => "R",
            KeyCode::T => "T",
            KeyCode::V => "V",
            KeyCode::W => "W",
            KeyCode::X => "X",
            KeyCode::Z => "Z",
            KeyCode::MediaPlayPause => "Media Play/Pause",
            KeyCode::MediaNext => "Media Next",
            KeyCode::MediaPrev => "Media Previous",
        }
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        if raw == " " {
            return Some(KeyCode::Space);
        }
        match lower.as_str() {
            "space" => Some(KeyCode::Space),
            "enter" | "return" => Some(KeyCode::Enter),
            "esc" | "escape" => Some(KeyCode::Escape),
            "backspace" | "back" => Some(KeyCode::Backspace),
            "tab" => Some(KeyCode::Tab),
            "left" | "arrowleft" => Some(KeyCode::Left),
            "right" | "arrowright" => Some(KeyCode::Right),
            "up" | "arrowup" => Some(KeyCode::Up),
            "down" | "arrowdown" => Some(KeyCode::Down),
            "pageup" | "pgup" | "prior" => Some(KeyCode::PageUp),
            "pagedown" | "pgdn" | "next" => Some(KeyCode::PageDown),
            "home" => Some(KeyCode::Home),
            "end" => Some(KeyCode::End),
            "f1" => Some(KeyCode::F1),
            "f11" => Some(KeyCode::F11),
            "[" | "bracketleft" | "lbracket" => Some(KeyCode::BracketLeft),
            "]" | "bracketright" | "rbracket" => Some(KeyCode::BracketRight),
            "," | "comma" => Some(KeyCode::Comma),
            "." | "period" | "dot" => Some(KeyCode::Period),
            "/" | "slash" => Some(KeyCode::Slash),
            "0" => Some(KeyCode::Digit0),
            "1" => Some(KeyCode::Digit1),
            "2" => Some(KeyCode::Digit2),
            "3" => Some(KeyCode::Digit3),
            "4" => Some(KeyCode::Digit4),
            "5" => Some(KeyCode::Digit5),
            "6" => Some(KeyCode::Digit6),
            "7" => Some(KeyCode::Digit7),
            "8" => Some(KeyCode::Digit8),
            "9" => Some(KeyCode::Digit9),
            "a" => Some(KeyCode::A),
            "c" => Some(KeyCode::C),
            "f" => Some(KeyCode::F),
            "j" => Some(KeyCode::J),
            "k" => Some(KeyCode::K),
            "l" => Some(KeyCode::L),
            "m" => Some(KeyCode::M),
            "n" => Some(KeyCode::N),
            "o" => Some(KeyCode::O),
            "p" => Some(KeyCode::P),
            "r" => Some(KeyCode::R),
            "t" => Some(KeyCode::T),
            "v" => Some(KeyCode::V),
            "w" => Some(KeyCode::W),
            "x" => Some(KeyCode::X),
            "z" => Some(KeyCode::Z),
            "mediaplaypause" | "media_play_pause" => Some(KeyCode::MediaPlayPause),
            "medianext" | "media_next" => Some(KeyCode::MediaNext),
            "mediaprev" | "media_prev" => Some(KeyCode::MediaPrev),
            _ => None,
        }
    }

    /// `Some(n)` for the digit keys 0..9.
    pub fn digit(self) -> Option<u8> {
        DIGITS.iter().position(|d| *d == self).map(|i| i as u8)
    }
}

/// Map a Win32 key event to a logical key.
///
/// Navigation, function and media keys use the virtual-key code (layout independent anyway).
/// Letters, digits and punctuation use the hardware scan code (physical key, US position), so
/// `K` still plays/pauses when the Persian layout turns that key into «ن». When the scan code is 0
/// (synthetic input), the US virtual-key code is used instead.
pub fn key_from_win32(vk: u16, scan: u16) -> Option<KeyCode> {
    let by_vk = match vk {
        0x20 => Some(KeyCode::Space),
        0x0D => Some(KeyCode::Enter),
        0x1B => Some(KeyCode::Escape),
        0x08 => Some(KeyCode::Backspace),
        0x09 => Some(KeyCode::Tab),
        0x25 => Some(KeyCode::Left),
        0x26 => Some(KeyCode::Up),
        0x27 => Some(KeyCode::Right),
        0x28 => Some(KeyCode::Down),
        0x21 => Some(KeyCode::PageUp),
        0x22 => Some(KeyCode::PageDown),
        0x24 => Some(KeyCode::Home),
        0x23 => Some(KeyCode::End),
        0x70 => Some(KeyCode::F1),
        0x7A => Some(KeyCode::F11),
        0x60..=0x69 => Some(DIGITS[(vk - 0x60) as usize]),
        0xB3 => Some(KeyCode::MediaPlayPause),
        0xB0 => Some(KeyCode::MediaNext),
        0xB1 => Some(KeyCode::MediaPrev),
        _ => None,
    };
    if by_vk.is_some() {
        return by_vk;
    }
    let extended = scan & 0xFF00 != 0;
    let sc = scan & 0x00FF;
    if sc != 0 && !extended {
        if let Some(k) = key_from_scan(sc) {
            return Some(k);
        }
        // A real scan code we do not use: ignore it, even if the layout's vk looks like one of ours.
        return None;
    }
    key_from_us_vk(vk)
}

fn key_from_scan(sc: u16) -> Option<KeyCode> {
    Some(match sc {
        0x02..=0x0A => DIGITS[(sc - 0x01) as usize],
        0x0B => KeyCode::Digit0,
        0x11 => KeyCode::W,
        0x13 => KeyCode::R,
        0x14 => KeyCode::T,
        0x18 => KeyCode::O,
        0x19 => KeyCode::P,
        0x1A => KeyCode::BracketLeft,
        0x1B => KeyCode::BracketRight,
        0x1E => KeyCode::A,
        0x21 => KeyCode::F,
        0x24 => KeyCode::J,
        0x25 => KeyCode::K,
        0x26 => KeyCode::L,
        0x2C => KeyCode::Z,
        0x2D => KeyCode::X,
        0x2E => KeyCode::C,
        0x2F => KeyCode::V,
        0x31 => KeyCode::N,
        0x32 => KeyCode::M,
        0x33 => KeyCode::Comma,
        0x34 => KeyCode::Period,
        0x35 => KeyCode::Slash,
        _ => return None,
    })
}

fn key_from_us_vk(vk: u16) -> Option<KeyCode> {
    Some(match vk {
        0x30..=0x39 => DIGITS[(vk - 0x30) as usize],
        0x41 => KeyCode::A,
        0x43 => KeyCode::C,
        0x46 => KeyCode::F,
        0x4A => KeyCode::J,
        0x4B => KeyCode::K,
        0x4C => KeyCode::L,
        0x4D => KeyCode::M,
        0x4E => KeyCode::N,
        0x4F => KeyCode::O,
        0x50 => KeyCode::P,
        0x52 => KeyCode::R,
        0x54 => KeyCode::T,
        0x56 => KeyCode::V,
        0x57 => KeyCode::W,
        0x58 => KeyCode::X,
        0x5A => KeyCode::Z,
        0xDB => KeyCode::BracketLeft,
        0xDD => KeyCode::BracketRight,
        0xBC => KeyCode::Comma,
        0xBE => KeyCode::Period,
        0xBF => KeyCode::Slash,
        _ => return None,
    })
}

/// Optional guard evaluated against `PlayerState` when resolving a keybinding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingCondition {
    Always,
    WhenFullscreen,
    WhenPaused,
}

impl BindingCondition {
    pub fn matches(self, st: &PlayerState) -> bool {
        match self {
            BindingCondition::Always => true,
            BindingCondition::WhenFullscreen => st.fullscreen,
            BindingCondition::WhenPaused => st.paused,
        }
    }
}

/// Single declarative keybinding entry (readable by the UI to render a shortcuts panel).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyBinding {
    pub key: KeyCode,
    pub modifiers: Modifiers,
    pub condition: BindingCondition,
    pub description: &'static str,
    pub command: Command,
}

impl KeyBinding {
    pub fn format_shortcut(&self) -> String {
        format_keys(self.key, self.modifiers)
    }
}

fn format_keys(key: KeyCode, modifiers: Modifiers) -> String {
    let mut parts = Vec::with_capacity(4);
    if modifiers.ctrl {
        parts.push("Ctrl");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    parts.push(key.display_name());
    parts.join("+")
}

/// Keys that do something in the UI itself rather than sending one fixed engine command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiAction {
    /// Jump to this percentage of the file (0, 10, ... 90).
    SeekPercent(u8),
    /// Open the Settings sheet (Ctrl+,).
    OpenSettings,
    /// Open the Settings sheet on its Shortcuts tab (?, F1).
    ShowShortcuts,
    /// Repeat all, repeat one, shuffle (music only).
    NextPlayMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiBinding {
    pub key: KeyCode,
    pub modifiers: Modifiers,
    pub description: &'static str,
    pub action: UiAction,
}

/// Result of [`Keymap::resolve_action`].
#[derive(Debug, Clone, PartialEq)]
pub enum KeyAction {
    Command(Command),
    Ui(UiAction),
}

/// One row of the read-only "Shortcuts" tab. `keys` are keycap labels; `specs` are the key specs
/// (as in [`parse_key_spec`]) the row stands for, so a test can prove every listed key works.
#[derive(Debug, Clone, Copy)]
pub struct ShortcutRow {
    pub action: &'static str,
    pub keys: &'static [&'static str],
    pub specs: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct ShortcutGroup {
    pub title: &'static str,
    pub rows: &'static [ShortcutRow],
}

const fn row(
    action: &'static str,
    keys: &'static [&'static str],
    specs: &'static [&'static str],
) -> ShortcutRow {
    ShortcutRow { action, keys, specs }
}

/// The full key table of the design (section 5), grouped for the Shortcuts tab.
pub const SHORTCUT_GROUPS: &[ShortcutGroup] = &[
    ShortcutGroup {
        title: "Playback",
        rows: &[
            row("Play / pause", &["Space", "K"], &["space", "k"]),
            row("Back / forward 5 s", &["\u{2190}", "\u{2192}"], &["left", "right"]),
            row("Back / forward 1 s", &["Shift+\u{2190}", "Shift+\u{2192}"], &["shift+left", "shift+right"]),
            row("Back / forward 10 s", &["J", "L"], &["j", "l"]),
            row("Jump to 0% \u{2026} 90%", &["0 \u{2026} 9"], &["0", "5", "9"]),
            row("Start of the file", &["Home"], &["home"]),
            row("Previous / next frame (paused)", &[",", "."], &[",", "."]),
            row("Slower / faster", &["[", "]"], &["[", "]"]),
            row("Normal speed", &["Backspace"], &["backspace"]),
            row("Repeat all / one / shuffle (music)", &["R"], &["r"]),
        ],
    },
    ShortcutGroup {
        title: "Sound and subtitles",
        rows: &[
            row("Volume down / up", &["\u{2193}", "\u{2191}"], &["down", "up"]),
            row("Mute", &["M"], &["m"]),
            row("Next audio track", &["A"], &["a"]),
            row("Subtitles on / off", &["C"], &["c"]),
            row("Subtitle delay \u{2212}0.1 s / +0.1 s", &["Z", "X"], &["z", "x"]),
        ],
    },
    ShortcutGroup {
        title: "Files and window",
        rows: &[
            row("Previous / next file", &["P", "N"], &["p", "n"]),
            row("Open file", &["Ctrl+O"], &["ctrl+o"]),
            row("Close file", &["Ctrl+W"], &["ctrl+w"]),
            row("Full screen", &["Enter", "F11"], &["enter", "f11"]),
            row("Close popup, then leave full screen", &["Esc"], &["esc"]),
            row("Always on top", &["T"], &["t"]),
            row("Settings", &["Ctrl+,"], &["ctrl+,"]),
            row("Shortcut list", &["?", "F1"], &["shift+/", "f1"]),
        ],
    },
    ShortcutGroup {
        title: "Mouse",
        rows: &[
            row("Play / pause", &["Click"], &[]),
            row("Back / forward 5 s", &["Side buttons"], &[]),
            row("Volume", &["Wheel"], &[]),
            row("Zoom in / out", &["Pinch", "Ctrl+Wheel"], &[]),
            row("Back / forward 5 s", &["Wheel on seek bar"], &[]),
            row("Move the window", &["Drag"], &[]),
            row("File menu", &["Right-click"], &[]),
        ],
    },
];

/// Data-driven keymap shared by the Win32 shell, UI shortcuts view, and test pipe.
#[derive(Debug, Clone)]
pub struct Keymap {
    bindings: Vec<KeyBinding>,
    ui_bindings: Vec<UiBinding>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::default_keymap()
    }
}

impl Keymap {
    pub fn default_keymap() -> Self {
        use BindingCondition as Cond;
        use Modifiers as Mod;

        let b = |key: KeyCode, modifiers: Modifiers, condition: Cond, description: &'static str, command: Command| {
            KeyBinding {
                key,
                modifiers,
                condition,
                description,
                command,
            }
        };

        let bindings = vec![
            b(KeyCode::Space, Mod::NONE, Cond::Always, "Play / Pause", Command::TogglePause),
            b(KeyCode::K, Mod::NONE, Cond::Always, "Play / Pause", Command::TogglePause),
            b(KeyCode::MediaPlayPause, Mod::NONE, Cond::Always, "Play / Pause", Command::TogglePause),
            b(
                KeyCode::Left,
                Mod::NONE,
                Cond::Always,
                "Seek back 5 s",
                Command::SeekRel {
                    seconds: -5.0,
                    mode: SeekMode::Exact,
                },
            ),
            b(
                KeyCode::Right,
                Mod::NONE,
                Cond::Always,
                "Seek forward 5 s",
                Command::SeekRel {
                    seconds: 5.0,
                    mode: SeekMode::Exact,
                },
            ),
            b(
                KeyCode::Left,
                Mod::SHIFT,
                Cond::Always,
                "Seek back 1 s",
                Command::SeekRel {
                    seconds: -1.0,
                    mode: SeekMode::Exact,
                },
            ),
            b(
                KeyCode::Right,
                Mod::SHIFT,
                Cond::Always,
                "Seek forward 1 s",
                Command::SeekRel {
                    seconds: 1.0,
                    mode: SeekMode::Exact,
                },
            ),
            b(
                KeyCode::J,
                Mod::NONE,
                Cond::Always,
                "Seek back 10 s",
                Command::SeekRel {
                    seconds: -10.0,
                    mode: SeekMode::Keyframe,
                },
            ),
            b(
                KeyCode::L,
                Mod::NONE,
                Cond::Always,
                "Seek forward 10 s",
                Command::SeekRel {
                    seconds: 10.0,
                    mode: SeekMode::Keyframe,
                },
            ),
            b(
                KeyCode::Home,
                Mod::NONE,
                Cond::Always,
                "Start of the file",
                Command::SeekAbs {
                    seconds: 0.0,
                    mode: SeekMode::Exact,
                },
            ),
            b(KeyCode::Up, Mod::NONE, Cond::Always, "Volume up", Command::AdjustVolume { delta: VOLUME_STEP }),
            b(
                KeyCode::Down,
                Mod::NONE,
                Cond::Always,
                "Volume down",
                Command::AdjustVolume {
                    delta: -VOLUME_STEP,
                },
            ),
            b(KeyCode::M, Mod::NONE, Cond::Always, "Mute / Unmute", Command::ToggleMute),
            b(KeyCode::Enter, Mod::NONE, Cond::Always, "Toggle fullscreen", Command::ToggleFullscreen),
            b(KeyCode::F11, Mod::NONE, Cond::Always, "Toggle fullscreen", Command::ToggleFullscreen),
            b(
                KeyCode::Escape,
                Mod::NONE,
                Cond::WhenFullscreen,
                "Exit fullscreen",
                Command::SetFullscreen { fullscreen: false },
            ),
            b(
                KeyCode::BracketLeft,
                Mod::NONE,
                Cond::Always,
                "Decrease speed",
                Command::AdjustSpeed { delta: -SPEED_STEP },
            ),
            b(
                KeyCode::BracketRight,
                Mod::NONE,
                Cond::Always,
                "Increase speed",
                Command::AdjustSpeed { delta: SPEED_STEP },
            ),
            b(KeyCode::Backspace, Mod::NONE, Cond::Always, "Reset speed to 1x", Command::ResetSpeed),
            // Page Up / Page Down always step files.
            b(KeyCode::PageDown, Mod::NONE, Cond::Always, "Next file in folder", Command::Next),
            b(KeyCode::PageUp, Mod::NONE, Cond::Always, "Previous file in folder", Command::Prev),
            b(KeyCode::N, Mod::NONE, Cond::Always, "Next file in folder", Command::Next),
            b(KeyCode::MediaNext, Mod::NONE, Cond::Always, "Next file in folder", Command::Next),
            b(KeyCode::P, Mod::NONE, Cond::Always, "Previous file in folder", Command::Prev),
            b(KeyCode::MediaPrev, Mod::NONE, Cond::Always, "Previous file in folder", Command::Prev),
            b(KeyCode::C, Mod::NONE, Cond::Always, "Cycle subtitles", Command::CycleSub),
            b(KeyCode::V, Mod::NONE, Cond::Always, "Cycle subtitles", Command::CycleSub),
            b(KeyCode::A, Mod::NONE, Cond::Always, "Cycle audio track", Command::CycleAudio),
            b(
                KeyCode::Z,
                Mod::NONE,
                Cond::Always,
                "Subtitle delay -0.1 s",
                Command::AdjustSubDelay {
                    delta: -SUB_DELAY_STEP,
                },
            ),
            b(
                KeyCode::X,
                Mod::NONE,
                Cond::Always,
                "Subtitle delay +0.1 s",
                Command::AdjustSubDelay {
                    delta: SUB_DELAY_STEP,
                },
            ),
            b(KeyCode::Z, Mod::SHIFT, Cond::Always, "Subtitle delay -1 s", Command::AdjustSubDelay { delta: -1.0 }),
            b(KeyCode::X, Mod::SHIFT, Cond::Always, "Subtitle delay +1 s", Command::AdjustSubDelay { delta: 1.0 }),
            b(KeyCode::T, Mod::NONE, Cond::Always, "Always on top", Command::ToggleAlwaysOnTop),
            b(KeyCode::O, Mod::CTRL, Cond::Always, "Open file", Command::OpenDialog),
            b(KeyCode::W, Mod::CTRL, Cond::Always, "Close file", Command::CloseVideo),
            b(
                KeyCode::Comma,
                Mod::NONE,
                Cond::WhenPaused,
                "Previous frame (when paused)",
                Command::FrameStep { forward: false },
            ),
            b(
                KeyCode::Period,
                Mod::NONE,
                Cond::WhenPaused,
                "Next frame (when paused)",
                Command::FrameStep { forward: true },
            ),
        ];

        let mut ui_bindings: Vec<UiBinding> = DIGITS
            .iter()
            .enumerate()
            .map(|(i, &key)| UiBinding {
                key,
                modifiers: Mod::NONE,
                description: "Jump to a point of the file",
                action: UiAction::SeekPercent(i as u8 * 10),
            })
            .collect();
        ui_bindings.push(UiBinding {
            key: KeyCode::Comma,
            modifiers: Mod::CTRL,
            description: "Settings",
            action: UiAction::OpenSettings,
        });
        ui_bindings.push(UiBinding {
            key: KeyCode::Slash,
            modifiers: Mod::SHIFT,
            description: "Shortcut list",
            action: UiAction::ShowShortcuts,
        });
        ui_bindings.push(UiBinding {
            key: KeyCode::F1,
            modifiers: Mod::NONE,
            description: "Shortcut list",
            action: UiAction::ShowShortcuts,
        });
        ui_bindings.push(UiBinding {
            key: KeyCode::R,
            modifiers: Mod::NONE,
            description: "Repeat all, repeat one, shuffle",
            action: UiAction::NextPlayMode,
        });

        Self {
            bindings,
            ui_bindings,
        }
    }

    pub fn bindings(&self) -> &[KeyBinding] {
        &self.bindings
    }

    pub fn ui_bindings(&self) -> &[UiBinding] {
        &self.ui_bindings
    }

    /// Resolve to an engine command. UI-only keys that still map to a command (the digit jumps)
    /// are converted with the current duration; Settings / Shortcut keys return `None`.
    pub fn resolve(&self, key: KeyCode, modifiers: Modifiers, st: &PlayerState) -> Option<Command> {
        match self.resolve_action(key, modifiers, st)? {
            KeyAction::Command(c) => Some(c),
            KeyAction::Ui(UiAction::SeekPercent(p)) => seek_percent_command(p, st),
            KeyAction::Ui(_) => None,
        }
    }

    /// Full resolution used by the UI: engine commands and UI actions.
    pub fn resolve_action(&self, key: KeyCode, modifiers: Modifiers, st: &PlayerState) -> Option<KeyAction> {
        if let Some(b) = self
            .bindings
            .iter()
            .find(|b| b.key == key && b.modifiers == modifiers && b.condition.matches(st))
        {
            return Some(KeyAction::Command(b.command.clone()));
        }
        self.ui_bindings
            .iter()
            .find(|b| b.key == key && b.modifiers == modifiers)
            .map(|b| KeyAction::Ui(b.action))
    }

    /// Parse a key spec such as `"space"`, `"shift+left"`, `"ctrl+o"`, or `","` and resolve it.
    pub fn resolve_spec(&self, spec: &str, st: &PlayerState) -> Option<Command> {
        let (key, mods) = parse_key_spec(spec)?;
        self.resolve(key, mods, st)
    }

    /// Like [`Keymap::resolve_spec`] but also returns UI actions.
    pub fn resolve_spec_action(&self, spec: &str, st: &PlayerState) -> Option<KeyAction> {
        let (key, mods) = parse_key_spec(spec)?;
        self.resolve_action(key, mods, st)
    }

    /// Keycap label of the first binding that sends `command` (for tooltips), e.g. "Space".
    pub fn shortcut_for(&self, command: &Command) -> Option<String> {
        self.bindings
            .iter()
            .find(|b| &b.command == command)
            .map(|b| b.format_shortcut())
    }
}

/// `SeekAbs` for a digit key (needs a known duration).
pub fn seek_percent_command(percent: u8, st: &PlayerState) -> Option<Command> {
    if !(st.duration.is_finite() && st.duration > 0.0) {
        return None;
    }
    Some(Command::SeekAbs {
        seconds: st.duration * f64::from(percent.min(100)) / 100.0,
        mode: SeekMode::Keyframe,
    })
}

/// Parse a textual shortcut specification (e.g., `"Ctrl+O"`, `"shift+left"`, `"."`, `"ctrl+,"`, `"?"`).
pub fn parse_key_spec(spec: &str) -> Option<(KeyCode, Modifiers)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    if spec == " " {
        return Some((KeyCode::Space, Modifiers::NONE));
    }
    if trimmed == "?" {
        return Some((KeyCode::Slash, Modifiers::SHIFT));
    }

    let mut mods = Modifiers::NONE;
    // "ctrl+," / "ctrl++" style: the last part is everything after the last '+' that follows a modifier.
    let (mod_part, key_part) = match trimmed.rfind('+') {
        Some(i) if i + 1 < trimmed.len() => (&trimmed[..i], &trimmed[i + 1..]),
        Some(_) => return None,
        None => ("", trimmed),
    };
    if !mod_part.is_empty() {
        for modifier in mod_part.split('+') {
            match modifier.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods.ctrl = true,
                "shift" => mods.shift = true,
                "alt" => mods.alt = true,
                _ => return None,
            }
        }
    }

    let key = KeyCode::from_name(key_part)?;
    Some((key, mods))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bindings_cover_core_shortcuts() {
        let km = Keymap::default_keymap();
        let st = PlayerState::default();

        assert_eq!(km.resolve_spec("space", &st), Some(Command::TogglePause));
        assert_eq!(km.resolve_spec("k", &st), Some(Command::TogglePause));
        assert_eq!(
            km.resolve_spec("left", &st),
            Some(Command::SeekRel {
                seconds: -5.0,
                mode: SeekMode::Exact
            })
        );
        assert_eq!(
            km.resolve_spec("shift+right", &st),
            Some(Command::SeekRel {
                seconds: 1.0,
                mode: SeekMode::Exact
            })
        );
        assert_eq!(
            km.resolve_spec("j", &st),
            Some(Command::SeekRel {
                seconds: -10.0,
                mode: SeekMode::Keyframe
            })
        );
        assert_eq!(
            km.resolve_spec("l", &st),
            Some(Command::SeekRel {
                seconds: 10.0,
                mode: SeekMode::Keyframe
            })
        );
        assert_eq!(km.resolve_spec("up", &st), Some(Command::AdjustVolume { delta: 5.0 }));
        assert_eq!(km.resolve_spec("down", &st), Some(Command::AdjustVolume { delta: -5.0 }));
        assert_eq!(km.resolve_spec("m", &st), Some(Command::ToggleMute));
        assert_eq!(km.resolve_spec("enter", &st), Some(Command::ToggleFullscreen));
        assert_eq!(km.resolve_spec("f", &st), None);
        assert_eq!(km.resolve_spec("[", &st), Some(Command::AdjustSpeed { delta: -0.1 }));
        assert_eq!(km.resolve_spec("]", &st), Some(Command::AdjustSpeed { delta: 0.1 }));
        assert_eq!(km.resolve_spec("backspace", &st), Some(Command::ResetSpeed));
        assert_eq!(km.resolve_spec("n", &st), Some(Command::Next));
        assert_eq!(km.resolve_spec("pagedown", &st), Some(Command::Next));
        assert_eq!(km.resolve_spec("p", &st), Some(Command::Prev));
        assert_eq!(km.resolve_spec("pageup", &st), Some(Command::Prev));
        assert_eq!(km.resolve_spec("c", &st), Some(Command::CycleSub));
        assert_eq!(km.resolve_spec("v", &st), Some(Command::CycleSub));
        assert_eq!(km.resolve_spec("a", &st), Some(Command::CycleAudio));
        assert_eq!(km.resolve_spec("ctrl+o", &st), Some(Command::OpenDialog));
    }

    #[test]
    fn conditional_bindings_respect_player_state() {
        let km = Keymap::default_keymap();
        let mut st = PlayerState::default();

        // Esc only leaves fullscreen when currently fullscreen.
        st.fullscreen = false;
        assert_eq!(km.resolve_spec("esc", &st), None);
        st.fullscreen = true;
        assert_eq!(
            km.resolve_spec("esc", &st),
            Some(Command::SetFullscreen { fullscreen: false })
        );

        // Comma / Period only frame-step when paused.
        st.paused = false;
        assert_eq!(km.resolve_spec(",", &st), None);
        assert_eq!(km.resolve_spec(".", &st), None);
        st.paused = true;
        assert_eq!(
            km.resolve_spec(",", &st),
            Some(Command::FrameStep { forward: false })
        );
        assert_eq!(
            km.resolve_spec(".", &st),
            Some(Command::FrameStep { forward: true })
        );
    }

    #[test]
    fn bindings_format_readable_labels_for_ui() {
        let km = Keymap::default_keymap();
        let open = km
            .bindings()
            .iter()
            .find(|b| b.command == Command::OpenDialog)
            .unwrap();
        assert_eq!(open.format_shortcut(), "Ctrl+O");
    }

    // ---- added with the UI (design section 5) ----

    fn playing_state() -> PlayerState {
        let mut st = PlayerState::default();
        st.path = Some("C:\\v.mkv".into());
        st.duration = 200.0;
        st
    }

    #[test]
    fn page_keys_always_step_files() {
        let km = Keymap::default_keymap();
        let st = playing_state();
        assert_eq!(km.resolve_spec("pagedown", &st), Some(Command::Next));
        assert_eq!(km.resolve_spec("pageup", &st), Some(Command::Prev));
        assert_eq!(km.resolve_spec("n", &st), Some(Command::Next));
        assert_eq!(km.resolve_spec("p", &st), Some(Command::Prev));
    }

    #[test]
    fn new_design_keys_resolve() {
        let km = Keymap::default_keymap();
        let st = playing_state();
        assert_eq!(km.resolve_spec("f11", &st), Some(Command::ToggleFullscreen));
        assert_eq!(
            km.resolve_spec("home", &st),
            Some(Command::SeekAbs {
                seconds: 0.0,
                mode: SeekMode::Exact
            })
        );
        assert_eq!(km.resolve_spec("z", &st), Some(Command::AdjustSubDelay { delta: -0.1 }));
        assert_eq!(km.resolve_spec("x", &st), Some(Command::AdjustSubDelay { delta: 0.1 }));
        assert_eq!(km.resolve_spec("t", &st), Some(Command::ToggleAlwaysOnTop));
        assert_eq!(km.resolve_spec("ctrl+w", &st), Some(Command::CloseVideo));
        assert_eq!(km.resolve_spec("mediaplaypause", &st), Some(Command::TogglePause));
        // Digits jump to a share of the file.
        assert_eq!(
            km.resolve_spec("3", &st),
            Some(Command::SeekAbs {
                seconds: 60.0,
                mode: SeekMode::Keyframe
            })
        );
        assert_eq!(
            km.resolve_spec("0", &st),
            Some(Command::SeekAbs {
                seconds: 0.0,
                mode: SeekMode::Keyframe
            })
        );
        // No duration yet: digits do nothing.
        assert_eq!(km.resolve_spec("5", &PlayerState::default()), None);
        // UI-only keys.
        assert_eq!(
            km.resolve_spec_action("ctrl+,", &st),
            Some(KeyAction::Ui(UiAction::OpenSettings))
        );
        assert_eq!(km.resolve_spec_action("?", &st), Some(KeyAction::Ui(UiAction::ShowShortcuts)));
        assert_eq!(km.resolve_spec_action("f1", &st), Some(KeyAction::Ui(UiAction::ShowShortcuts)));
        // Ctrl+, is not the plain comma (frame step).
        assert_eq!(km.resolve_spec("ctrl+,", &st), None);
    }

    #[test]
    fn physical_keys_work_on_a_persian_layout() {
        // On the Persian layout the K key sends a different vk / character, but the same scan code.
        assert_eq!(key_from_win32(0x00, 0x25), Some(KeyCode::K));
        assert_eq!(key_from_win32(0xBA, 0x25), Some(KeyCode::K));
        assert_eq!(key_from_win32(0x4B, 0x25), Some(KeyCode::K));
        assert_eq!(key_from_win32(0x46, 0x21), Some(KeyCode::F));
        assert_eq!(key_from_win32(0x00, 0x33), Some(KeyCode::Comma));
        assert_eq!(key_from_win32(0x00, 0x35), Some(KeyCode::Slash));
        assert_eq!(key_from_win32(0x00, 0x1A), Some(KeyCode::BracketLeft));
        assert_eq!(key_from_win32(0x00, 0x2C), Some(KeyCode::Z));
        // Digit row 1..9, 0.
        assert_eq!(key_from_win32(0x00, 0x02), Some(KeyCode::Digit1));
        assert_eq!(key_from_win32(0x00, 0x0A), Some(KeyCode::Digit9));
        assert_eq!(key_from_win32(0x00, 0x0B), Some(KeyCode::Digit0));
        // Numpad digits by vk.
        assert_eq!(key_from_win32(0x63, 0x51), Some(KeyCode::Digit3));
        // Navigation keys by vk (arrows carry the extended flag in the scan code).
        assert_eq!(key_from_win32(0x25, 0xE04B), Some(KeyCode::Left));
        assert_eq!(key_from_win32(0x21, 0xE049), Some(KeyCode::PageUp));
        assert_eq!(key_from_win32(0x7A, 0x57), Some(KeyCode::F11));
        assert_eq!(key_from_win32(0x20, 0x39), Some(KeyCode::Space));
        // Synthetic input without a scan code falls back to the US vk.
        assert_eq!(key_from_win32(0x4E, 0), Some(KeyCode::N));
        // Keys we do not use.
        assert_eq!(key_from_win32(0x51, 0x10), None); // Q
        assert_eq!(key_from_win32(0x10, 0x2A), None); // Shift alone
    }

    #[test]
    fn every_key_in_the_shortcut_table_works() {
        let km = Keymap::default_keymap();
        let mut st = playing_state();
        st.paused = true;
        st.fullscreen = true;
        for group in SHORTCUT_GROUPS {
            for row in group.rows {
                assert!(!row.keys.is_empty(), "{} has no keycap", row.action);
                for spec in row.specs {
                    assert!(
                        km.resolve_spec_action(spec, &st).is_some(),
                        "shortcut '{}' ({}) does nothing",
                        spec,
                        row.action
                    );
                }
            }
        }
    }

    #[test]
    fn key_specs_parse_modifiers_and_punctuation() {
        assert_eq!(parse_key_spec("ctrl+,"), Some((KeyCode::Comma, Modifiers::CTRL)));
        assert_eq!(parse_key_spec("Shift+Left"), Some((KeyCode::Left, Modifiers::SHIFT)));
        assert_eq!(parse_key_spec("?"), Some((KeyCode::Slash, Modifiers::SHIFT)));
        assert_eq!(parse_key_spec("ctrl+"), None);
        assert_eq!(parse_key_spec("hyper+k"), None);
        assert_eq!(KeyCode::Digit7.digit(), Some(7));
        assert_eq!(KeyCode::K.digit(), None);
        let km = Keymap::default_keymap();
        assert_eq!(km.shortcut_for(&Command::TogglePause).as_deref(), Some("Space"));
        assert_eq!(km.shortcut_for(&Command::CloseVideo).as_deref(), Some("Ctrl+W"));
    }
}
