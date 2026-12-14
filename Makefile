PREFIX ?= /usr/local
DESTDIR ?=

.PHONY: build install uninstall test
build:
	cargo build --release --locked

test:
	cargo test --locked

install: build
	install -Dm755 target/release/sandboxWM $(DESTDIR)$(PREFIX)/bin/sandboxWM
	install -Dm755 contrib/sandboxwm-session $(DESTDIR)$(PREFIX)/bin/sandboxwm-session
	install -Dm644 contrib/sandboxwm.desktop $(DESTDIR)$(PREFIX)/share/wayland-sessions/sandboxwm.desktop
	install -Dm644 contrib/sandboxwm-portals.conf $(DESTDIR)$(PREFIX)/share/xdg-desktop-portal/sandboxwm-portals.conf
	install -Dm644 config/config.toml $(DESTDIR)$(PREFIX)/share/sandboxWM/config.toml

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/sandboxWM $(DESTDIR)$(PREFIX)/bin/sandboxwm-session
	rm -f $(DESTDIR)$(PREFIX)/share/wayland-sessions/sandboxwm.desktop
	rm -f $(DESTDIR)$(PREFIX)/share/xdg-desktop-portal/sandboxwm-portals.conf
	rm -f $(DESTDIR)$(PREFIX)/share/sandboxWM/config.toml
