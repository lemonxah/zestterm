# zestterm

A GPU terminal emulator written in Rust, with its own terminal engine.

Early days: it runs a shell and full-screen programs such as nvim and htop, but it is not ready to replace your terminal yet.

## Working

- Own escape sequence parser and screen model, in the separate `zestterm-vt` crate with no GUI code
- 16, 256 and true colour, wide characters, emoji and icon fonts
- Alternate screen, scrollback, and rewrapping of long lines on resize
- Mouse reporting, focus events and synchronized output
- Text drawn with wgpu from a glyph atlas, with the shell read on its own thread

## Planned

1. Selection, clipboard and a config file
2. Images with the kitty graphics protocol
3. Tabs, splits and menus, using iced
4. HDR images

## Building

```sh
cargo build --release
./target/release/zestterm
```

Run a program instead of your shell with `zestterm -e htop`. Set `ZESTTERM_FONT` to choose a font family.

## Licence

MIT
