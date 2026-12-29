Name:           translateapp
Version:        0.5.0
Release:        1%{?dist}
Summary:        Wayland translator with selection popup, terminal UI and screenshot OCR
License:        MIT
URL:            https://github.com/barberloiter/translateapp
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  rust >= 1.85
BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  fontconfig-devel
BuildRequires:  freetype-devel
BuildRequires:  wayland-devel
BuildRequires:  libxkbcommon-devel
BuildRequires:  mesa-libEGL-devel
BuildRequires:  mesa-libGL-devel

Requires:       wl-clipboard
Requires:       curl >= 7.87
Requires:       wtype
Requires:       tesseract
Recommends:     spectacle
Recommends:     xdg-desktop-portal
Recommends:     xdg-desktop-portal-kde
Recommends:     speech-dispatcher
Recommends:     tesseract-langpack-chi_sim
Recommends:     tesseract-langpack-eng

%global debug_package %{nil}
%global __strip /bin/true

%description
TranslateApp is a Wayland translation helper with three parts: a resident
backend, a terminal UI and an on-demand selection popup. It supports
selection, input and screenshot-OCR translation, multiple translation
providers, TTS and favorites.

%prep
%autosetup

%build
cargo build --release --locked

%install
rm -rf %{buildroot}
install -Dm755 target/release/translateapp      %{buildroot}%{_bindir}/translateapp
install -Dm755 target/release/translateapp-tui  %{buildroot}%{_bindir}/translateapp-tui
install -Dm755 target/release/translateapp-popup %{buildroot}%{_bindir}/translateapp-popup
install -Dm644 data/translateapp.desktop        %{buildroot}%{_datadir}/applications/translateapp.desktop
install -Dm644 data/translateapp-autostart.desktop %{buildroot}%{_sysconfdir}/xdg/autostart/translateapp.desktop
install -Dm644 data/translateapp.svg            %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/translateapp.svg

%files
%{_bindir}/translateapp
%{_bindir}/translateapp-tui
%{_bindir}/translateapp-popup
%{_datadir}/applications/translateapp.desktop
%{_datadir}/icons/hicolor/scalable/apps/translateapp.svg
%config(noreplace) %{_sysconfdir}/xdg/autostart/translateapp.desktop
%license LICENSE
%doc README.md

%changelog
* Wed Dec 30 2026 translateapp contributors <barberloiter@users.noreply.github.com> - 0.5.0-1
- Launch the TUI in the system default terminal (x-terminal-emulator)
  instead of preferring konsole
- Remove the custom TUI skin so it follows the terminal's own colors
- Bump version to 0.5.0

* Tue Dec 29 2026 translateapp contributors <barberloiter@users.noreply.github.com> - 0.4.0-1
- Add local dictionary lookup: plain-text dictionary files declared in
  config.toml, with fallback to the translation API on miss
- TUI: Ctrl+F clears the input; Esc quits from the translate view
- Bump version to 0.4.0

* Mon Dec 28 2026 translateapp contributors <barberloiter@users.noreply.github.com> - 0.3.0-1
- Add multi-provider support: configure several services and switch the
  active one from the TUI settings
- Auto-append /v1 to OpenAI-compatible endpoints and allow empty API keys
  for local servers; auto-detect the model from /models when unset
- Bump version to 0.3.0

* Wed Dec 02 2026 translateapp contributors <barberloiter@users.noreply.github.com> - 0.2.0-1
- Fix popup crash by running a Tokio runtime for the zbus backend
- Pin KDE portal app_id through a systemd app unit
- Make config and favorites writes atomic with 0600 permissions
- Persist language changes and serialize config updates
- Serialize favorite updates and add OCR timeout
- Bump version to 0.2.0

* Tue Dec 01 2026 translateapp contributors <barberloiter@users.noreply.github.com> - 0.1.0-1
- Initial package
