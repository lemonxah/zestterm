use std::fmt::Write;

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, NamedKey};
use zestterm_vt::Terminal;

use super::handover::Request;
use crate::config::Settings;
use crate::render::{Frame, Renderer, Scene};

pub type Line = (usize, String);

pub fn draw(renderer: &mut Renderer, settings: &Settings, lines: &[Line]) {
    let area = renderer.area();
    let size = renderer.grid_size(area);
    let mut terminal = Terminal::new(size.cols, size.rows, 0);
    terminal.set_colors(settings.theme.colors());
    let top = size.rows.saturating_sub(lines.len()) / 2;
    let mut text = String::from("\x1b[?25l\x1b[?7l");
    for (row, (width, line)) in lines.iter().enumerate() {
        let left = size.cols.saturating_sub(*width) / 2;
        let _ = write!(text, "\x1b[{};{}H{line}", top + row + 1, left + 1);
    }
    terminal.feed(text.as_bytes());
    let frame = Frame {
        terminal: &terminal,
        area,
        focused: true,
        cursor: 0.0,
        trail: None,
        lag: 0.0,
        flash: 0.0,
        vi: None,
        selection: None,
        link: None,
    };
    renderer.build(&Scene {
        frames: &[frame],
        ..Scene::default()
    });
    renderer.draw();
}

pub struct Question {
    pub screen: String,
    pub request: Request,
    pub renderer: Renderer,
    pub settings: Settings,
}

impl Question {
    pub fn key(event: &KeyEvent) -> Option<bool> {
        if event.state != ElementState::Pressed || event.repeat {
            return None;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Enter) => Some(true),
            Key::Named(NamedKey::Escape) => Some(false),
            Key::Character(text) if text.eq_ignore_ascii_case("y") => Some(true),
            Key::Character(text) if text.eq_ignore_ascii_case("n") => Some(false),
            _ => None,
        }
    }

    pub fn draw(&mut self) -> &Renderer {
        let name: String = self
            .request
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect();
        let title = format!("{name} wants to use the screens");
        let mut lines = vec![(title.chars().count(), format!("\x1b[1m{title}\x1b[m"))];
        for text in [
            "",
            "Your shells keep running and come back when it ends",
            "",
            "Enter or Y hands them over, Esc or N refuses",
        ] {
            lines.push((text.len(), text.to_owned()));
        }
        draw(&mut self.renderer, &self.settings, &lines);
        &self.renderer
    }
}
