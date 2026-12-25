# zestterm

A GPU terminal emulator written in Rust, with its own terminal engine.

Early days: it runs a shell and full-screen programs such as nvim and htop, but it is not ready to replace your terminal yet.

## Working

- Own escape sequence parser and screen model, in the separate `zestterm-vt` crate with no GUI code
- True colour, wide characters, joined emoji, icon fonts, underline styles and colours
- Scrollback, and rewrapping of long lines on resize
- Vim motions, visual selection and search over the whole scrollback
- Mouse selection, clipboard, and Ctrl+click on links
- Images with the kitty, sixel and iTerm2 protocols, and [our own](PROTOCOL.md)
- Tabs, split panes, and sessions that keep running without a window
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

In vi mode: `h j k l w b e W B E ge 0 ^ $ gg G { } % f F t T ; , H M L`, `Ctrl+D/U/F/B/E/Y`, `zz zt zb`, counts, `/ ? n N * #`, `v V Ctrl+V`, `iw`, `o`, `y yy Y yiw`.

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
- Sessions do not survive a restart, or a logout when systemd-logind has `KillUserProcesses=yes`.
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

`[status]` sets what the status line shows on the `left` and `right`: `mode`, `tabs`, `session`, `directory`, `git`, `process`, `title`, `pending`, `search`, `scroll` and `size`.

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
