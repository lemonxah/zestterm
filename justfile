version := `grep '^version' Cargo.toml | head -1 | sed 's/.*"\(.*\)"/\1/'`

[doc("Show current version")]
current:
    @echo "{{version}}"

[doc("Run zestterm")]
run *args:
    cargo run --release -- {{args}}

[doc("Run all tests")]
test:
    cargo test --workspace

[doc("Build release binary")]
build:
    cargo build --release

[doc("Build and install locally")]
install: build
    sudo install -Dm755 target/release/zestterm /usr/bin/zestterm
    sudo install -Dm755 target/release/zestterm-tty /usr/bin/zestterm-tty
    sudo install -Dm644 zestterm.desktop /usr/share/applications/zestterm.desktop
    sudo install -Dm644 zestterm.svg /usr/share/icons/hicolor/scalable/apps/zestterm.svg
    -sudo update-desktop-database -q /usr/share/applications
    -sudo gtk-update-icon-cache -q /usr/share/icons/hicolor
    @echo "Installed"

[doc("Remove the installed files")]
uninstall:
    sudo rm -f /usr/bin/zestterm /usr/bin/zestterm-tty /etc/profile.d/zestterm-tty.sh /usr/share/applications/zestterm.desktop /usr/share/icons/hicolor/scalable/apps/zestterm.svg
    -sudo update-desktop-database -q /usr/share/applications
    @echo "Uninstalled"

[doc("Start zestterm-tty when logging in on a text console, except tty6 and root")]
tty-default: install
    sudo install -Dm644 zestterm-tty.sh /etc/profile.d/zestterm-tty.sh
    @echo "Log in on tty1 to tty5 to use it. tty6 stays a normal Linux console"

[doc("Go back to the normal Linux console on every TTY")]
tty-default-off:
    sudo rm -f /etc/profile.d/zestterm-tty.sh
    @echo "Text consoles are back to normal"
