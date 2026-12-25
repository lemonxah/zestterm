use std::io::Write;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::ModifiersState;
use winit_common::xkb;
use xkbcommon::xkb as lib;

use super::TtyError;
use crate::config::TtyConfig;

const OFFSET: u32 = 8;

pub struct Keyboard {
    keymap: lib::Keymap,
    state: lib::State,
    keys: xkb::Context,
    repeating: Option<(u32, Instant)>,
    delay: Duration,
    interval: Duration,
}

fn console_setting(name: &str) -> String {
    let text = std::fs::read_to_string("/etc/vconsole.conf").unwrap_or_default();
    text.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim().trim_matches('"').to_owned())
        .unwrap_or_default()
}

fn keymap_file(text: &str) -> std::io::Result<OwnedFd> {
    let fd = rustix::fs::memfd_create("zestterm-keymap", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(text.as_bytes())?;
    file.write_all(&[0])?;
    Ok(file.into())
}

impl Keyboard {
    pub fn new(config: &TtyConfig) -> Result<Self, TtyError> {
        let context = lib::Context::new(lib::CONTEXT_NO_FLAGS);
        let compile = |layout: &str, variant: &str, model: &str, options: Option<String>| {
            lib::Keymap::new_from_names(
                &context,
                "",
                model,
                layout,
                variant,
                options,
                lib::KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        let keymap = if config.keyboard_layout.is_empty() {
            let options = Some(console_setting("XKBOPTIONS")).filter(|o| !o.is_empty());
            compile(
                &console_setting("XKBLAYOUT"),
                &console_setting("XKBVARIANT"),
                &console_setting("XKBMODEL"),
                options,
            )
        } else {
            let layout = config.keyboard_layout.as_str();
            let (layout, variant) = layout
                .strip_suffix(')')
                .and_then(|l| l.split_once('('))
                .unwrap_or((layout, ""));
            compile(layout, variant, "", None)
        }
        .or_else(|| compile("us", "", "", None))
        .ok_or(TtyError::Keyboard)?;
        let text = keymap.get_as_string(lib::KEYMAP_FORMAT_TEXT_V1);
        let file = keymap_file(&text).map_err(|_| TtyError::Keyboard)?;
        let mut keys = xkb::Context::new().map_err(|_| TtyError::Keyboard)?;
        keys.set_keymap_from_fd(file, text.len() + 1);
        if keys.key_context().is_none() {
            return Err(TtyError::Keyboard);
        }
        let mut keyboard = Self {
            state: lib::State::new(&keymap),
            keymap,
            keys,
            repeating: None,
            delay: Duration::from_millis(config.repeat_delay.max(50)),
            interval: Duration::from_secs(1) / config.repeat_rate.clamp(1, 200) as u32,
        };
        keyboard.sync();
        Ok(keyboard)
    }

    pub fn reset(&mut self) {
        let locked = self.state.serialize_mods(lib::STATE_MODS_LOCKED);
        let layout = self.state.serialize_layout(lib::STATE_LAYOUT_LOCKED);
        self.state = lib::State::new(&self.keymap);
        self.state.update_mask(0, 0, locked, 0, 0, layout);
        self.repeating = None;
        self.sync();
    }

    fn sync(&mut self) {
        let mods = |kind| self.state.serialize_mods(kind);
        let layout = |kind| self.state.serialize_layout(kind);
        if let Some(state) = self.keys.state_mut() {
            state.update_modifiers(
                mods(lib::STATE_MODS_DEPRESSED),
                mods(lib::STATE_MODS_LATCHED),
                mods(lib::STATE_MODS_LOCKED),
                layout(lib::STATE_LAYOUT_DEPRESSED),
                layout(lib::STATE_LAYOUT_LATCHED),
                layout(lib::STATE_LAYOUT_LOCKED),
            );
        }
    }

    pub fn modifiers(&self) -> ModifiersState {
        let active = |name: &str| {
            self.state
                .mod_name_is_active(name, lib::STATE_MODS_EFFECTIVE)
        };
        let mut modifiers = ModifiersState::empty();
        for (name, flag) in [
            (lib::MOD_NAME_SHIFT, ModifiersState::SHIFT),
            (lib::MOD_NAME_CTRL, ModifiersState::CONTROL),
            (lib::MOD_NAME_ALT, ModifiersState::ALT),
            (lib::MOD_NAME_LOGO, ModifiersState::META),
        ] {
            modifiers.set(flag, active(name));
        }
        modifiers
    }

    pub fn leds(&self) -> input::Led {
        let mut leds = input::Led::empty();
        for (name, led) in [
            (lib::LED_NAME_CAPS, input::Led::CAPSLOCK),
            (lib::LED_NAME_NUM, input::Led::NUMLOCK),
            (lib::LED_NAME_SCROLL, input::Led::SCROLLLOCK),
        ] {
            leds.set(led, self.state.led_name_is_active(name));
        }
        leds
    }

    fn event(&mut self, code: u32, pressed: bool, repeat: bool) -> Option<KeyEvent> {
        let state = if pressed {
            ElementState::Pressed
        } else {
            ElementState::Released
        };
        let mut context = self.keys.key_context()?;
        Some(context.process_key_event(code + OFFSET, state, repeat))
    }

    pub fn key(&mut self, code: u32, pressed: bool) -> Option<KeyEvent> {
        let event = self.event(code, pressed, false);
        let direction = if pressed {
            lib::KeyDirection::Down
        } else {
            lib::KeyDirection::Up
        };
        self.state.update_key((code + OFFSET).into(), direction);
        self.sync();
        if pressed && self.keymap.key_repeats((code + OFFSET).into()) {
            self.repeating = Some((code, Instant::now() + self.delay));
        } else if self.repeating.is_some_and(|(held, _)| held == code) {
            self.repeating = None;
        }
        event
    }

    pub fn stop_repeat(&mut self) {
        self.repeating = None;
    }

    pub fn next_repeat(&self) -> Option<Instant> {
        self.repeating.map(|(_, at)| at)
    }

    pub fn repeat(&mut self) -> Option<KeyEvent> {
        let (code, at) = self.repeating?;
        let now = Instant::now();
        if now < at {
            return None;
        }
        self.repeating = Some((code, now.max(at + self.interval)));
        self.event(code, true, true)
    }
}

#[cfg(test)]
mod tests {
    use winit::keyboard::{Key, NamedKey};

    use super::*;

    #[test]
    fn keys_follow_the_layout_and_modifiers() {
        let config = TtyConfig {
            keyboard_layout: "de".into(),
            ..TtyConfig::default()
        };
        let mut keyboard = Keyboard::new(&config).unwrap();
        let press = |keyboard: &mut Keyboard, code| {
            let event = keyboard.key(code, true).unwrap();
            keyboard.key(code, false);
            event
        };
        assert_eq!(press(&mut keyboard, 21).text.as_deref(), Some("z"));
        keyboard.key(42, true);
        assert_eq!(keyboard.modifiers(), ModifiersState::SHIFT);
        assert_eq!(press(&mut keyboard, 3).text.as_deref(), Some("\""));
        keyboard.key(42, false);
        assert!(keyboard.modifiers().is_empty());
        assert_eq!(
            press(&mut keyboard, 103).logical_key,
            Key::Named(NamedKey::ArrowUp)
        );
        keyboard.key(30, true);
        assert!(keyboard.next_repeat().is_some());
        keyboard.key(30, false);
        assert!(keyboard.next_repeat().is_none());
    }
}
