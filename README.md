# zestterm

A GPU terminal emulator written in Rust, with its own terminal engine.

Early days: it runs a shell and full-screen programs such as nvim and htop, but it is not ready to replace your terminal yet.

## Working

- Own escape sequence parser and screen model, in the separate `zestterm-vt` crate with no GUI code
- True colour, wide characters, joined emoji, icon fonts, underline styles and colours
- Scrollback, and rewrapping of long lines on resize
- Vim motions, visual selection and search over the whole scrollback, and vim changes on the command line
- Mouse selection, clipboard, and Ctrl+click on links
- Images with the kitty, sixel and iTerm2 protocols, and [our own](PROTOCOL.md)
- Animated images: GIF, WebP and PNG files, and the kitty animation commands
- Tabs, split panes, and sessions that keep running without a window
- Animations for the cursor, scrolling, pane focus and the bell
- Transparency, themes, a status line and rebindable keys, reloaded live when the files change
- Mouse reporting, synchronized output, bracketed paste, hyperlinks, notifications and the kitty keyboard protocol
- Text drawn with wgpu from a glyph atlas, with the shell read on its own thread

## Planned

1. Menus, using iced
2. HDR output. HDR pictures are read at full range but shown in SDR for now
3. Animated pictures, and kitty relative placements
4. Input methods, blinking text and ligatures

## Install

Packages are built for each release and attached to the [releases page](https://github.com/lemonxah/zestterm/releases). They are for 64-bit Intel and AMD.

| System | How |
| --- | --- |
| Debian 12, Ubuntu 22.04 and newer | `sudo apt install ./zestterm_*-debian12_amd64.deb` |
| Debian 13 and newer | `sudo apt install ./zestterm_*-debian13_amd64.deb` |
| Fedora | `sudo dnf install ./zestterm-*.rpm` |
| Arch | The [`zestterm`](https://aur.archlinux.org/packages/zestterm) AUR package, or `makepkg -si` in `pkg/arch/zestterm-git` for the latest code |
| Nix | `nix profile install github:lemonxah/zestterm` |
| Anything else | The AppImage |
| Plain binaries | Unpack `zestterm-*-linux-x86_64.tar.xz` and run `bin/zestterm`, or run `./install.sh` to install for your user |

The AppImage and the plain binaries do not contain `zestterm-tty`.

## Keys

| Key | Action |
| --- | --- |
| `Ctrl+Shift+Space`, `Ctrl+Esc` | Vi mode. `i`, `q` or `Esc` leaves it |
| `Ctrl+Shift+F` | Search backwards through the scrollback |
| `Ctrl+Shift+C` / `Ctrl+Shift+V`, `Super+C` / `Super+V` | Copy / paste |
| `Shift+PageUp` / `Shift+PageDown` | Scroll |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Font size |
| `Ctrl+Shift+B` | Show or hide the status line |
| `Ctrl+Shift+T` / `Ctrl+Shift+W` | New tab / close the pane |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |

These follow the prefix, `Ctrl+A`. The status line shows `PREFIX` while it waits for the second key. Press the prefix twice to send it to the program.

| Key | Action |
| --- | --- |
| `c`, `n`, `p`, `Tab`, `1` to `9` | New, next, previous, last used and numbered tab |
| `,` | Rename the tab. An empty name shows the running program again |
| `<` `>` | Move the tab |
| `\|` or `%`, `-` or `"` | Split to the right, split down |
| `h j k l` or arrows, `o` | Go to a pane by direction, go to the next one |
| `H J K L` or `Ctrl` with arrows | Resize. Repeats without the prefix for 0.7 seconds |
| `z` | Fill the tab with the pane, and back. The tab shows `Z` |
| `x` | Close the pane. Asks first when a program is running |
| `!` | Move the pane to its own tab |
| `d` | Detach |
| `[`, `/`, `]` | Vi mode, search, paste |

A click selects a pane or a tab, and dragging the line between panes resizes them. New tabs and panes start in the directory of the current one. A `!` on a tab means its bell rang.

### Vi mode

| Keys | Action |
| --- | --- |
| `h j k l w b e W B E ge 0 ^ $ gg G { } % f F t T ; , H M L`, `Ctrl+D/U/F/B/E/Y` | Move. Counts work |
| `zz zt zb` | Scroll the line to the middle, top or bottom |
| `/ ? n N * #` | Search. Small letters also find capitals |
| `v V Ctrl+V`, `o` | Select characters, lines or a block, go to the other end |
| `y`, `yy`, `Y` | Copy, also to the clipboard |

These change the command line of the shell:

| Keys | Action |
| --- | --- |
| `c`, `d` | Change or delete, with a motion, a text object or a selection |
| `cc dd C D S s x X`, `r`, `~` | As in vim |
| `p P`, `u` | Put what was copied or deleted, undo |
| `i a I A` | Leave vi mode with the shell cursor at that place |
| `:s/old/new/` | Replace the first `old`. With `g` at the end every one, with `i` in capitals and small letters. `old` is plain text, not a pattern. Any sign can take the place of `/` |
| `:q` | Leave vi mode |

Text objects, after `y`, `c`, `d` or in a selection: `iw aw iW aW`, `i" a"` and the same with `'` and `` ` ``, `i( a( ib ab`, `i[ a[`, `i{ a{ iB aB`, `i< a<`. When the cursor is in front of the quotes or brackets, the next ones on the line are used.

- zsh tells zestterm where the command line starts and ends. zestterm starts zsh with its own `ZDOTDIR` for this, which loads your files as usual. `shell_integration = false` turns that off. It applies to new shells
- In bash and other shells, over ssh, and in a zsh without the integration, zestterm presses the arrow keys and Backspace instead. `:s` does not work there
- Text above the command line and full-screen programs cannot be changed
- `.` and `Ctrl+R` are missing

## Sessions

Each desktop window has a session: a background process, `zestterm-server`, that holds its shells and scrollback. Detaching closes the window and leaves the shells running.

| Command | Action |
| --- | --- |
| `zestterm --attach [NAME]` | Open a session. Without a name, the one detached last |
| `zestterm --session NAME` | Open the session with this name, or start it |
| `zestterm --sessions` | List sessions |
| `zestterm --end NAME` | End a session and its shells |

- Unnamed sessions get a number. The `session` part of the status line shows the name.
- A session is shown in one window at a time. Attaching it elsewhere closes the first window.
- Closing a window ends its session. Set `on_close = "detach"` to keep it.
- When a window crashes, is killed, or loses its desktop, the session is kept for `keep_lost` minutes and listed as `lost`. A desktop that stops the systemd units of its apps when it exits stops the session too.
- In zestwm, `zwmctl restart` opens the windows again with their sessions, unless `keep_lost` is 0.
- Sessions do not survive a restart of the computer, or a logout when systemd-logind has `KillUserProcesses=yes`.
- Shells keep the environment they started with, such as `WAYLAND_DISPLAY`. New panes use that of the current window.
- A session started by another build of zestterm is opened with that build.
- The background process parses the output too and keeps its own scrollback, about 35 MB for 10000 full lines.

```toml
[sessions]
enabled = true
on_close = "end"
keep_lost = 60
```

`enabled` is read when a window opens. Without sessions, tabs and panes work but detaching does not. Sessions need `XDG_RUNTIME_DIR`.

## Configuration

`zestterm --default-config` prints every setting with its default. Save it as `~/.config/zestterm/config.toml` and change what you like.

`theme = "name"` loads `~/.config/zestterm/themes/name.toml`, which can set `foreground`, `background`, `color0` to `color15`, `cursor`, `cursor_text`, and the `selection_`, `match_`, `current_match_`, `status_` and `mode_` colours listed in `src/theme.rs`. The `[colors]` table in `config.toml` overrides the theme.

`[keys]` maps a key to an action from `src/keys.rs`, to `none`, or to `send:text`. Two keys separated by a space are pressed one after the other, and `prefix` stands for the key set at the top of the file. An empty prefix turns those bindings off:

```toml
prefix = "ctrl+space"

[keys]
"ctrl+shift+f" = "none"
"alt+s" = "search"
"alt+h" = "pane-left"
"prefix v" = "split-right"
```

`[status]` sets what the status line shows on the `left` and `right`: `mode`, `tabs`, `session`, `directory`, `git`, `process`, `title`, `pending`, `search`, `scroll`, `size`, `user`, `host`, `date`, `clock` and `text`.

| Setting | Meaning |
| --- | --- |
| `clock_format`, `date_format` | what `clock` and `date` show, in the format of `strftime` |
| `text` | what `text` shows |
| `directory_style` | `"home"` for `~/git/x`, `"full"` for `/home/me/git/x`, `"name"` for `x` |
| `git_counts` | the counts after the branch |
| `single_tab` | `tabs` also shows a tab that is the only one and has no name |

`user` and `host` are those of this computer, also in an ssh session.

`[animation]` sets how things move. Times are in milliseconds, up to 5000, and `0` turns one off. `enabled = false` turns all of them off:

```toml
[animation]
enabled = true
cursor_trail = 400
cursor_trail_start = 2
cursor_fade = 200
scroll = 200
pane_focus = 250
bell = 0
pictures = true
```

| Setting | Meaning |
| --- | --- |
| `cursor_trail` | how long the trail behind the cursor takes to catch up after a jump |
| `cursor_trail_start` | the shortest jump that leaves a trail, in cells. Moving to another pane always does |
| `cursor_fade` | how long a blinking cursor takes to fade in or out, at most `blink_interval` |
| `scroll` | how long scrolling through the scrollback takes to settle. Long jumps move by one screen |
| `pane_focus` | how long the border takes to move to another pane |
| `bell` | how long a pane flashes when a program rings the bell |
| `pictures` | whether animated images play. With `false` they stay on the frame they show |

Full-screen programs such as nvim scroll by themselves, so `scroll` does not apply to them. Fading redraws the window about 16 times a second while the cursor blinks. `cursor_fade = 0` brings that back to twice a second.

`git` shows the branch, or the commit when no branch is checked out, for the directory of the running program. After it come a stopped `rebase`, `merge`, `cherry-pick`, `revert` or `bisect`, and these counts when they are not zero:

| Sign | Counts |
| --- | --- |
| `↑` `↓` | commits ahead of and behind the upstream branch |
| `!` | files with conflicts |
| `+` | staged files |
| `~` | modified files |
| `?` | untracked files |

It needs `git` installed and Linux. It is read again after output and when the window gets focus, at most every 300 ms and less often in repositories where `git status` is slow. Changes made by other programs show at the next of these.

Programs can put text on the clipboard with OSC 52, also over ssh. Reading it is off by default, because any program could then read what you copied without asking. To allow it:

```toml
[clipboard]
programs_can_read = true
```

Blur needs a compositor that supports it. Hyprland blurs every transparent window by itself, so turn it off there with a `no_blur` window rule.

## Without a desktop

`zestterm-tty` runs on a Linux text console, drawing directly to the monitors. Log in on a console such as Ctrl+Alt+F3 and run it there.

- With more than one monitor, the first start shows the number and name of each and a picture of the layout. The arrow keys move the highlighted monitor, Tab, a number or a click picks another, Enter saves. Rows above and below are possible. `ctrl+shift+o` or `zestterm-tty --arrange` opens it again. The layout is kept in `~/.local/state/zestterm/monitors`.
- Each monitor gets its own shell. `super` with the arrow keys moves the keyboard between monitors, `ctrl+shift+m` goes to the next one, and clicking a monitor selects it. The caret is shown only on the selected monitor.
- When the last shell on one monitor ends, all of them end and zestterm exits.
- Tabs and panes work as they do in a window. Sessions do not: `zestterm-tty` cannot detach, and its shells end with it.
- With `-e COMMAND`, only the first monitor starts, running the command.
- Ctrl+Alt+F1 to F12 switch consoles.
- The clipboard is shared between the monitors but not with a desktop. Ctrl+click copies a link.

Start a desktop from any shell inside it, such as `start-hyprland`, `sway` or `startx`. zestterm asks before handing over the screens, and takes them back when the desktop ends. The shells keep running meanwhile.

- Programs that use libseat are noticed when they ask for the screens. `startx`, `xinit`, `startplasma-wayland`, `kwin_wayland`, `gnome-session` and `gnome-shell` are noticed by name.
- `zestterm-tty run PROGRAM` hands over without asking, and works for any other program.
- If the program shows nothing, Ctrl+C on the console stops it.

If it crashes, cannot draw, or stops responding for 10 seconds, the normal Linux console comes back with the error. When started with `exec`, a plain shell is started there, with `ZESTTERM_FALLBACK=1` set.

`just tty-default` makes it start when you log in on a text console, and `just tty-default-off` undoes that. It installs `/etc/profile.d/zestterm-tty.sh`, which bash and zsh read; fish does not. tty6 and root logins keep the normal console, and so does the login prompt itself. Leaving zestterm logs you out. The packages do not turn this on. With one of them installed, use `sudo ln -s /usr/share/zestterm/zestterm-tty.sh /etc/profile.d/`.

Settings are in the `[tty]` section and are read when it starts:

| Setting | Meaning |
| --- | --- |
| `monitor` | the monitor selected at start; the largest when empty |
| `scale` | text scale; 0 picks it from the size of each monitor |
| `keyboard_layout` | such as `"us"` or `"de(nodeadkeys)"`; `/etc/vconsole.conf` when empty |
| `repeat_delay`, `repeat_rate` | key repeat, in milliseconds and keys per second |
| `pointer_speed` | from -1.0 to 1.0 |
| `hand_over` | `"ask"`, `"always"` or `"never"` when a desktop wants the screens |

It needs systemd-logind or seatd. Build without it using `--no-default-features`.

## Building

```sh
cargo build --release
./target/release/zestterm
```

Run a program instead of your shell with `zestterm -e htop`. Set `ZESTTERM_FONT` to choose a font family.

The full build needs the development files of libseat, libinput, libudev and libxkbcommon.

To build a package in a container instead, with Podman or Docker:

```sh
pkg/appimage/build-appimage.sh
pkg/deb/build-deb.sh debian:13
pkg/rpm/build-rpm.sh
```

The results are in `target/packages`. `just packages` builds all of them.

### Releasing

```sh
just release --alpha
just release --beta
just release
```

Each one picks the next version, tags it and pushes. GitHub Actions then runs the tests, builds the packages and publishes them on the releases page, with alphas and betas marked as pre-releases. If a test or a package fails, nothing is published. Add a version such as `0.2.0` to start a new one, or `--dry-run` to see the next version without releasing it. Text in `pkg/notes/v<version>.md` becomes the release notes.

A stable release also goes to the AUR: `just release` waits for GitHub to publish it, then pushes the new `PKGBUILD`. Alphas and betas are left out. If the wait is interrupted, run `just aur` later. `just aur --build --no-push` builds the package without pushing.

Once the release is out, `just ppa` signs the source package and uploads it to the [Ubuntu PPA](https://launchpad.net/~lemonxah/+archive/ubuntu/tools), where Launchpad builds it for Ubuntu 24.04 and 26.04. Use `just ppa --rev 2` to upload the same version again. `pkg/deb/test-source-build.sh ubuntu:24.04` tries that build on your own computer first.

## Licence

MIT
