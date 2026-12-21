# Omarchy theme and opening .rdp files

Approved 2026-12-21. Two independent changes, one pull request each, theme first.

## 1. Follow the Omarchy theme

**Why:** on Omarchy every app follows the desktop's theme; Porthole stayed Adwaita blue-grey.

- Background, text and accent come from `~/.local/state/omarchy/current/theme/colors.toml`, live.
- A theme's red and yellow are used for errors and warnings only if they are really reddish or
  yellowish. Some themes (Hackerman) define `red` as a green, and "Remove" must not look safe.
- Corners follow Hyprland's `decoration:rounding`, live.
- The remote picture is never tinted. Without Omarchy, or with high contrast on, nothing changes.

**Approaches:** (a) Porthole reads the palette itself: works everywhere without setup, updates open
windows. Picked. (b) An Omarchy template or hook writing GTK CSS: needs setting up on each machine,
and GTK reads its user stylesheet only at startup.

**Steps:** `app/src/theme.rs`: tolerant parser and stylesheet as pure, tested functions; a directory
monitor (a theme switch replaces the directory); Hyprland's sockets for the rounding.

## 2. Open .rdp files and rdp:// links

**Why:** administrators hand out `.rdp` files; they should open with a double click.

- `porthole work.rdp`, `porthole 'rdp://…'`, the file manager and the browser all work. Links are
  accepted in Microsoft's form (`rdp://full%20address=s:pc&…`) and as `rdp://user@host:port`.
- **Never connects on its own.** Hostile .rdp files are a known phishing trick, so a confirmation
  shows the address, the user, where it came from and what it asks for: Cancel, Save PC, Connect.
- Used: address, port, user, domain, program, sound, clipboard, microphone, camera, all monitors.
  Microphone and camera start off even when asked for.
- Not taken from the file, and said so: shared folders. Also never honoured: turning Network Level
  Authentication off, and saved passwords (encrypted for another PC, or in plain text in a link).
- A file that requires an RD Gateway is refused with an explanation.
- Not included: exporting, and `ms-rd:` links.

**Approaches:** (a) confirm, then sign in. Picked. (b) Straight to the password prompt: one click
less, but a hostile file is easier to fall for. (c) Import silently into the saved PCs: fills the
list with one-off files.

**Steps:** `crates/porthole-store/src/rdp.rs`: parser (UTF-8, UTF-16, size limit), tested with
malformed input; argument handling in `main.rs`; the confirmation in `dialogs`; MIME type and
desktop entry for the local install and the Flatpak.
