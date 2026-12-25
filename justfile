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
    sudo pkg/stage.sh /usr
    -sudo update-desktop-database -q /usr/share/applications
    -sudo gtk-update-icon-cache -q /usr/share/icons/hicolor
    @echo "Installed"

[doc("Remove the installed files")]
uninstall:
    sudo rm -rf /usr/share/zestterm /usr/share/doc/zestterm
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

[doc("Release a version: just release [--alpha | --beta] [VERSION] [--dry-run]")]
release *args:
    @pkg/release.sh {{args}}

[doc("Upload the released version to the Ubuntu PPA: just ppa [--rev N] [--no-upload] [--dry-run]")]
ppa *args:
    @pkg/deb/release-ppa.sh {{args}}

[doc("Push the released version to the AUR, which just release already does for stable versions: just aur [--build] [--no-push]")]
aur *args:
    @pkg/arch/release-aur.sh {{args}}

[doc("Build every package in containers: target/packages")]
packages:
    pkg/build-all.sh
