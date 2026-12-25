use std::time::{Duration, Instant};

use zestterm_vt::{Point, Selection, SelectionKind, Terminal, ViAction, ViKey, ViMode, word_at};

use crate::layout::Rect;
use crate::pty::GridSize;
use crate::session::Session;

pub const SYNC_TIMEOUT: Duration = Duration::from_millis(150);

pub type CellAt = (usize, usize);

pub struct Pane {
    pub session: Session,
    pub area: Rect,
    pub vi: Option<ViMode>,
    pub selection: Option<Selection>,
    pub alternate: bool,
    view_top: usize,
    sync_since: Option<Instant>,
}

fn point(terminal: &Terminal, cell: CellAt) -> Point {
    Point {
        line: terminal.view_top() + cell.1,
        col: cell.0,
    }
}

impl Pane {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            area: Rect::default(),
            vi: None,
            selection: None,
            alternate: false,
            view_top: 0,
            sync_since: None,
        }
    }

    pub fn settle(&mut self) -> bool {
        let mut terminal = self.session.terminal();
        if terminal.modes().synchronized {
            let since = *self.sync_since.get_or_insert_with(Instant::now);
            if since.elapsed() < SYNC_TIMEOUT {
                return false;
            }
            terminal.end_synchronized();
        }
        self.sync_since = None;
        if terminal.on_alternate_screen() != self.alternate {
            self.alternate = !self.alternate;
            self.vi = None;
            self.selection = None;
        }
        if let Some(vi) = &mut self.vi {
            terminal.set_view_top(self.view_top);
            vi.clamp(&terminal);
        }
        true
    }

    pub fn sync_deadline(&self) -> Option<Instant> {
        self.sync_since.map(|since| since + SYNC_TIMEOUT)
    }

    pub fn place(&mut self, area: Rect, size: GridSize) {
        self.area = area;
        if self.session.resize(size) {
            self.selection = None;
            if let Some(vi) = &mut self.vi {
                let terminal = self.session.terminal();
                vi.rehome(&terminal);
                self.view_top = terminal.view_top();
            }
        }
    }

    pub fn leave_vi(&mut self) {
        if self.vi.take().is_some() {
            self.session.terminal().scroll_to_bottom();
        }
    }

    pub fn enter_vi(&mut self) {
        if self.vi.is_none() {
            let terminal = self.session.terminal();
            let mut vi = ViMode::new(&terminal);
            if let Some(selection) = self.selection.take() {
                vi.start_visual(selection.kind, selection.anchor, selection.head);
                vi.clamp(&terminal);
            }
            self.view_top = terminal.view_top();
            self.vi = Some(vi);
        }
    }

    pub fn vi_key(&mut self, key: ViKey) -> ViAction {
        let Some(vi) = &mut self.vi else {
            return ViAction::None;
        };
        let mut terminal = self.session.terminal();
        terminal.set_view_top(self.view_top);
        let action = vi.key(&mut terminal, key);
        self.view_top = terminal.view_top();
        action
    }

    pub fn scroll_by(&mut self, lines: isize) {
        let mut terminal = self.session.terminal();
        terminal.scroll_view(lines);
        self.view_top = terminal.view_top();
        if let Some(vi) = &mut self.vi {
            vi.follow_view(&terminal);
        }
    }

    pub fn send(&mut self, bytes: Vec<u8>) {
        self.selection = None;
        self.session.terminal().scroll_to_bottom();
        self.session.write(bytes);
    }

    pub fn selected(&self) -> Option<Selection> {
        let marked = self.vi.as_ref().and_then(ViMode::selection);
        marked.or(self.selection)
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selected()?;
        Some(selection.text(&self.session.terminal()))
    }

    pub fn start_selection(&mut self, cell: CellAt, clicks: u8) {
        let terminal = self.session.terminal();
        let point = point(&terminal, cell);
        self.vi = None;
        self.selection = match clicks {
            1 => None,
            2 => {
                let (anchor, head) = word_at(&terminal, point);
                Some(Selection {
                    kind: SelectionKind::Char,
                    anchor,
                    head,
                })
            }
            _ => Some(Selection {
                kind: SelectionKind::Line,
                anchor: point,
                head: point,
            }),
        };
    }

    pub fn extend_selection(
        &mut self,
        cell: CellAt,
        (from, clicks): (CellAt, u8),
        outside: isize,
        block: bool,
    ) {
        let mut terminal = self.session.terminal();
        if outside != 0 {
            terminal.scroll_view(outside);
        }
        let head = point(&terminal, cell);
        if let Some(selection) = &mut self.selection {
            if clicks != 2 || head < selection.anchor || head > selection.head {
                selection.head = head;
            }
        } else if cell != from {
            let kind = if block {
                SelectionKind::Block
            } else {
                SelectionKind::Char
            };
            let anchor = point(&terminal, from);
            self.selection = Some(Selection { kind, anchor, head });
        }
    }

    pub fn link_at(&self, cell: CellAt) -> Option<(String, Selection)> {
        let terminal = self.session.terminal();
        let (uri, anchor, head) = zestterm_vt::link_at(&terminal, point(&terminal, cell))?;
        let kind = SelectionKind::Char;
        Some((uri, Selection { kind, anchor, head }))
    }
}
