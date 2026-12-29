%global debug_package %{nil}
%{!?cargo_target:%global cargo_target target}

Name:           zestterm
Version:        0.1.7
Release:        1%{?dist}
Summary:        GPU terminal emulator

License:        MIT
URL:            https://github.com/lemonxah/zestterm
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  rust >= 1.91
BuildRequires:  cargo >= 1.91
BuildRequires:  gcc
BuildRequires:  pkg-config
BuildRequires:  libinput-devel
BuildRequires:  libseat-devel
BuildRequires:  libxkbcommon-devel
BuildRequires:  systemd-devel

Requires:       fontconfig
Requires:       hicolor-icon-theme
Requires:       libX11
Requires:       libX11-xcb
Requires:       libxcb
Requires:       libXfixes
Requires:       libXi
Requires:       libxkbcommon-x11
Requires:       libwayland-client
Requires:       libwayland-egl
Requires:       libglvnd-egl
Requires:       vulkan-loader
Recommends:     default-fonts-core-mono
Recommends:     mesa-vulkan-drivers
Recommends:     git-core
Recommends:     libnotify
Recommends:     xdg-utils

%description
A terminal emulator drawn with the GPU. It has tabs, split panes, sessions that
keep running without a window, images, vim motions, themes and a status line.
zestterm-tty shows the same terminal on a text console without a desktop.

%prep
%autosetup

%build
export CARGO_TARGET_DIR=%{cargo_target}
export RUSTFLAGS="${RUSTFLAGS/-Cdebuginfo=2/-Cdebuginfo=0}"
cargo build --release --locked

%install
pkg/stage.sh %{buildroot}%{_prefix} %{cargo_target}/release

%files
%license LICENSE
%doc README.md
%{_docdir}/zestterm/PROTOCOL.md
%{_bindir}/zestterm
%{_bindir}/zestterm-tty
%{_datadir}/zestterm
%{_datadir}/applications/zestterm.desktop
%{_datadir}/icons/hicolor/scalable/apps/zestterm.svg
