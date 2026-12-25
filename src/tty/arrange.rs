use std::fmt::Write;

use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, NamedKey};

use super::board::{self, Line};
use super::layout::Layout;
use crate::config::Settings;
use crate::keys::Towards;
use crate::render::{Gpu, Renderer};

const DIGIT_ROWS: [[u8; 10]; 5] = [
    [7, 2, 7, 7, 5, 7, 7, 7, 7, 7],
    [5, 6, 1, 1, 5, 4, 4, 1, 5, 5],
    [5, 2, 7, 7, 7, 7, 7, 1, 7, 7],
    [5, 2, 4, 1, 1, 1, 5, 1, 5, 1],
    [7, 7, 7, 7, 1, 7, 7, 1, 7, 7],
];
const BOX: usize = 17;

pub struct Screen {
    pub name: String,
    pub size: (u32, u32),
    pub scale: f32,
}

struct Board {
    screen: Screen,
    renderer: Renderer,
}

pub enum Answer {
    Changed,
    Keep,
    Save,
    Cancel,
}

pub struct Arrange {
    pub layout: Layout,
    selected: String,
    boards: Vec<Board>,
    settings: Settings,
}

impl Arrange {
    pub fn new(
        gpu: &Gpu,
        settings: &Settings,
        layout: Layout,
        selected: String,
        screens: Vec<Screen>,
    ) -> Self {
        let boards = screens
            .into_iter()
            .map(|screen| {
                let (width, height) = screen.size;
                let settings = settings.clone();
                let renderer = Renderer::for_console(gpu, width, height, screen.scale, settings);
                Board { screen, renderer }
            })
            .collect();
        Self {
            layout,
            selected,
            boards,
            settings: settings.clone(),
        }
    }

    pub fn select(&mut self, name: &str) {
        if self.boards.iter().any(|board| board.screen.name == name) {
            self.selected = name.to_owned();
        }
    }

    pub fn key(&mut self, event: &KeyEvent) -> Answer {
        if event.state != ElementState::Pressed {
            return Answer::Keep;
        }
        let towards = match &event.logical_key {
            Key::Named(NamedKey::ArrowLeft) => Towards::Left,
            Key::Named(NamedKey::ArrowRight) => Towards::Right,
            Key::Named(NamedKey::ArrowUp) => Towards::Up,
            Key::Named(NamedKey::ArrowDown) => Towards::Down,
            Key::Named(NamedKey::Tab) => {
                let next = self
                    .layout
                    .neighbour(&self.selected, Towards::Next, 0.0, |_| 1.0);
                if let Some(next) = next {
                    self.selected = next.to_owned();
                }
                return Answer::Changed;
            }
            Key::Named(NamedKey::Enter) if !event.repeat => return Answer::Save,
            Key::Named(NamedKey::Escape) if !event.repeat => return Answer::Cancel,
            Key::Character(text) => {
                let picked = text
                    .parse::<usize>()
                    .ok()
                    .and_then(|number| self.boards.get(number.checked_sub(1)?));
                let Some(board) = picked else {
                    return Answer::Keep;
                };
                self.selected = board.screen.name.clone();
                return Answer::Changed;
            }
            _ => return Answer::Keep,
        };
        self.layout.shift(&self.selected, towards);
        Answer::Changed
    }

    fn picture(&self, own: usize) -> Vec<Line> {
        let mut lines = Vec::new();
        for patterns in DIGIT_ROWS {
            let mut line = String::from("\x1b[1m");
            let digits = (own + 1).to_string();
            for digit in digits.bytes() {
                let bits = patterns[usize::from(digit - b'0')];
                for bit in [4, 2, 1] {
                    line += if bits & bit != 0 { "██" } else { "  " };
                }
                line += "  ";
            }
            lines.push((8 * digits.len() - 2, line + "\x1b[m"));
        }
        let screen = &self.boards[own].screen;
        let title = format!("{}  {}x{}", screen.name, screen.size.0, screen.size.1);
        lines.push((0, String::new()));
        lines.push((title.chars().count(), format!("\x1b[1m{title}\x1b[m")));
        lines.push((0, String::new()));
        for row in &self.layout.rows {
            let mut drawn = [const { String::new() }; 4];
            for name in row {
                let Some(index) = self.boards.iter().position(|b| b.screen.name == *name) else {
                    continue;
                };
                let (width, height) = self.boards[index].screen.size;
                let inner = BOX - 2;
                let label = format!("{}  {name}", index + 1);
                let size = format!("{width}x{height}");
                let selected = *name == self.selected;
                let [tl, tr, bl, br, h, v] = if selected {
                    ['╔', '╗', '╚', '╝', '═', '║']
                } else {
                    ['┌', '┐', '└', '┘', '─', '│']
                };
                let color = if selected { "\x1b[1;34m" } else { "" };
                let bar = h.to_string().repeat(inner);
                let _ = write!(drawn[0], "{color}{tl}{bar}{tr}\x1b[m ");
                let _ = write!(drawn[1], "{color}{v}{label:^inner$.inner$}{v}\x1b[m ");
                let _ = write!(drawn[2], "{color}{v}{size:^inner$.inner$}{v}\x1b[m ");
                let _ = write!(drawn[3], "{color}{bl}{bar}{br}\x1b[m ");
            }
            let width = row.len() * (BOX + 1) - 1;
            lines.extend(drawn.map(|line| (width, line)));
        }
        lines.push((0, String::new()));
        for help in [
            "Arrange the screens to match your desk",
            "Arrow keys move the highlighted screen",
            "Tab, a number or a click picks another",
            "Enter saves, Esc leaves without saving",
        ] {
            lines.push((help.len(), help.to_owned()));
        }
        lines
    }

    pub fn draw(&mut self, name: &str) -> Option<&Renderer> {
        let own = self.boards.iter().position(|b| b.screen.name == name)?;
        let picture = self.picture(own);
        let renderer = &mut self.boards[own].renderer;
        board::draw(renderer, &self.settings, &picture);
        Some(renderer)
    }
}
