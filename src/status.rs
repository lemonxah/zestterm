use std::path::{Path, PathBuf};

use zestterm_vt::{Terminal, ViMode};

use crate::clock;
use crate::config::{DirectoryStyle, Segment, StatusConfig};
use crate::git::Repository;
use crate::process;
use crate::theme::{Rgba, Theme};

const LONGEST_BRANCH: usize = 40;
const LONGEST_TAB: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub color: Rgba,
    pub background: Option<Rgba>,
    pub bold: bool,
    pub tab: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabLabel {
    pub name: String,
    pub current: bool,
    pub zoomed: bool,
    pub bell: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub left: Vec<Span>,
    pub right: Vec<Span>,
}

pub struct Context<'a> {
    pub config: &'a StatusConfig,
    pub theme: &'a Theme,
    pub terminal: &'a Terminal,
    pub vi: Option<&'a ViMode>,
    pub foreground: Option<i32>,
    pub directory: Option<&'a Path>,
    pub git: Option<&'a Repository>,
    pub tabs: &'a [TabLabel],
    pub session: Option<&'a str>,
    pub prefix: bool,
    pub prompt: Option<&'a str>,
    pub error: Option<&'a str>,
    pub notice: Option<&'a str>,
}

fn shorten(path: &Path, style: DirectoryStyle) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if style == DirectoryStyle::Full {
        return path.display().to_string();
    }
    if style == DirectoryStyle::Name
        && home.as_deref() != Some(path)
        && let Some(name) = path.file_name()
    {
        return name.display().to_string();
    }
    if let Some(rest) = home.and_then(|home| path.strip_prefix(home).ok()) {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

fn plain(text: String, color: Rgba) -> Span {
    Span {
        text,
        color,
        background: None,
        bold: false,
        tab: None,
    }
}

fn tabs(labels: &[TabLabel], theme: &Theme) -> Vec<Span> {
    let labels = labels.iter().enumerate().map(|(index, label)| {
        let mut name: String = label.name.chars().take(LONGEST_TAB).collect();
        if name.len() < label.name.len() {
            name.push('…');
        }
        let zoomed = if label.zoomed { " Z" } else { "" };
        let bell = if label.bell { "!" } else { "" };
        Span {
            text: format!(" {} {name}{bell}{zoomed} ", index + 1),
            color: match (label.current, label.bell) {
                (true, _) => theme.selection_foreground,
                (false, true) => theme.palette[3],
                (false, false) => theme.status_muted,
            },
            background: label.current.then_some(theme.selection_background),
            bold: label.current,
            tab: Some(index),
        }
    });
    labels.collect()
}

fn git(repository: &Repository, theme: &Theme, with_counts: bool) -> Vec<Span> {
    let [_, _, green, yellow, _, purple, ..] = theme.palette;
    let mut head: String = repository.head.chars().take(LONGEST_BRANCH).collect();
    if head.len() < repository.head.len() {
        head.push('…');
    }
    let mut spans = vec![plain(format!(" {head} "), purple)];
    if let Some(operation) = repository.operation {
        spans.push(plain(format!("{operation} "), yellow));
    }
    if !with_counts {
        return spans;
    }
    let counts = [
        ('↑', repository.ahead, theme.status_muted),
        ('↓', repository.behind, theme.status_muted),
        ('!', repository.conflicts, theme.status_error),
        ('+', repository.staged, green),
        ('~', repository.modified, yellow),
        ('?', repository.untracked, theme.status_muted),
    ];
    spans.extend(
        counts
            .into_iter()
            .filter(|(_, count, _)| *count > 0)
            .map(|(sign, count, color)| plain(format!("{sign}{count} "), color)),
    );
    spans
}

impl Context<'_> {
    fn text(&self, segment: Segment) -> Option<String> {
        let terminal = self.terminal;
        match segment {
            Segment::Mode | Segment::Git | Segment::Tabs => None,
            Segment::Session => self.session.map(str::to_owned),
            Segment::Directory => self
                .directory
                .map(|path| shorten(path, self.config.directory_style)),
            Segment::Process => process::name(self.foreground?),
            Segment::Title => Some(terminal.title().to_owned()),
            Segment::Pending => Some(self.vi?.pending()),
            Segment::Search => {
                let vi = self.vi?;
                let (current, total) = vi.match_position()?;
                vi.pattern()?;
                Some(if total == 0 {
                    "no match".into()
                } else {
                    format!("{current}/{total}")
                })
            }
            Segment::Scroll => {
                if let Some(vi) = self.vi {
                    let line = vi.cursor().line.saturating_sub(terminal.first_line()) + 1;
                    let total = terminal.last_line() - terminal.first_line() + 1;
                    return Some(format!("{line}:{} of {total}", vi.cursor().col + 1));
                }
                let offset = terminal.scroll_offset();
                (offset > 0).then(|| format!("↑{offset}"))
            }
            Segment::Size => Some(format!("{}×{}", terminal.cols(), terminal.rows())),
            Segment::User => Some(process::user().to_owned()),
            Segment::Host => Some(process::host().to_owned()),
            Segment::Date => Some(clock::now(&self.config.date_format)),
            Segment::Clock => Some(clock::now(&self.config.clock_format)),
            Segment::Text => Some(self.config.text.clone()),
        }
        .filter(|text| !text.is_empty())
    }

    fn mode(&self) -> Span {
        let label = if self.prefix {
            "PREFIX"
        } else {
            self.vi.map_or("INSERT", ViMode::label)
        };
        let theme = self.theme;
        let color = match label {
            "INSERT" => theme.mode_insert,
            "NORMAL" => theme.mode_normal,
            "SEARCH" | "COMMAND" | "PREFIX" => theme.mode_search,
            _ => theme.mode_visual,
        };
        Span {
            text: format!(" {label} "),
            color: theme.mode_text,
            background: Some(color),
            bold: true,
            tab: None,
        }
    }

    fn spans(&self, segments: &[Segment], strong: Segment) -> Vec<Span> {
        segments
            .iter()
            .flat_map(|segment| match segment {
                Segment::Mode => {
                    let shown =
                        self.prefix || self.vi.is_some() || !self.terminal.on_alternate_screen();
                    shown.then(|| self.mode()).into_iter().collect()
                }
                Segment::Tabs => tabs(self.tabs, self.theme),
                Segment::Git => self.git.map_or_else(Vec::new, |repository| {
                    git(repository, self.theme, self.config.git_counts)
                }),
                _ => {
                    let color = if *segment == strong {
                        self.theme.status_foreground
                    } else {
                        self.theme.status_muted
                    };
                    let text = self.text(*segment);
                    text.map(|text| plain(format!(" {text} "), color))
                        .into_iter()
                        .collect()
                }
            })
            .collect()
    }

    pub fn build(&self) -> Status {
        let mut left = self.spans(&self.config.left, Segment::Directory);
        let right = self.spans(&self.config.right, Segment::Search);
        let message = if let Some(prompt) = self.prompt {
            Some((format!(" {prompt}"), self.theme.status_foreground))
        } else if let Some((sign, text)) = self.vi.and_then(ViMode::prompt) {
            Some((format!(" {sign}{text}▏"), self.theme.status_foreground))
        } else if let Some(error) = self.error {
            Some((format!(" {error}"), self.theme.status_error))
        } else {
            self.notice
                .map(|notice| (format!(" {notice}"), self.theme.status_foreground))
        };
        if let Some((text, color)) = message {
            left.retain(|span| span.background.is_some() || span.tab.is_some());
            left.push(plain(text, color));
        }
        Status { left, right }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(repository: &Repository) -> String {
        let spans = git(repository, &Theme::default(), true);
        spans.into_iter().map(|span| span.text).collect()
    }

    #[test]
    fn folders_are_written_in_three_ways() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let inside = home.join("git/zestterm");
        let full = inside.display().to_string();
        assert_eq!(shorten(&inside, DirectoryStyle::Home), "~/git/zestterm");
        assert_eq!(shorten(&inside, DirectoryStyle::Name), "zestterm");
        assert_eq!(shorten(&inside, DirectoryStyle::Full), full);
        assert_eq!(shorten(&home, DirectoryStyle::Home), "~");
        assert_eq!(shorten(&home, DirectoryStyle::Name), "~");
        assert_eq!(shorten(Path::new("/"), DirectoryStyle::Name), "/");
    }

    #[test]
    fn git_leaves_out_what_is_zero() {
        let mut repository = Repository {
            head: "main".into(),
            ..Repository::default()
        };
        assert_eq!(shown(&repository), " main ");
        repository.operation = Some("rebase");
        repository.ahead = 1;
        repository.conflicts = 2;
        repository.untracked = 12;
        assert_eq!(shown(&repository), " main rebase ↑1 !2 ?12 ");
        let short = git(&repository, &Theme::default(), false);
        let short: String = short.into_iter().map(|span| span.text).collect();
        assert_eq!(short, " main rebase ");
    }

    #[test]
    fn tabs_show_what_needs_attention() {
        let theme = Theme::default();
        let label = |name: &str| TabLabel {
            name: name.into(),
            current: false,
            zoomed: false,
            bell: false,
        };
        let labels = [
            TabLabel {
                current: true,
                zoomed: true,
                ..label("nvim")
            },
            TabLabel {
                bell: true,
                ..label("make")
            },
            label(&"x".repeat(LONGEST_TAB + 5)),
        ];
        let spans = tabs(&labels, &theme);
        assert_eq!(spans[0].text, " 1 nvim Z ");
        assert_eq!(spans[0].background, Some(theme.selection_background));
        assert_eq!(spans[1].text, " 2 make! ");
        assert_eq!(spans[1].tab, Some(1));
        assert_eq!(spans[2].text, format!(" 3 {}… ", "x".repeat(LONGEST_TAB)));
    }

    #[test]
    fn long_branch_names_are_cut() {
        let repository = Repository {
            head: "é".repeat(LONGEST_BRANCH + 1),
            ..Repository::default()
        };
        let expected = format!(" {}… ", "é".repeat(LONGEST_BRANCH));
        assert_eq!(shown(&repository), expected);
    }
}
