# NEON DE Keybindings & Gestures Reference

Complete reference of active keyboard shortcuts, Quick Look controls, pointer grabs, and touchpad gestures implemented in **NEON DE** (`neon-compositor`, `neon-shell`, and **NEON Files**).

---

## Global Desktop & Shell

| Action | Shortcut | Notes |
| --- | --- | --- |
| Open / Close App Drawer (Launchpad) | `Super + Space`, `Super + A`, `Alt + F1` | |
| Open / Close Spotlight Search | `Super + S`, `Alt + Space` | |
| Toggle Dynamic Island / Control Center | `Super + N` | |
| Open Clipboard History (Dynamic Island) | `Super + V` | |
| Launch Terminal | `Super + Return`, `Ctrl + Alt + T` | |
| Interactive Screenshot & Screen Record | `Print`, `Super + Shift + S`, `Super + Shift + 4` | |
| Instant Fullscreen Screenshot | `Super + Shift + 3` | |
| Quick Look Preview (Desktop) | `Ctrl + Space`, `Space` | Works on selected desktop icons or via Desktop right-click |
| Lock Screen | `Super + L` | |
| Switch Virtual Terminal (TTY 1–12) | `Ctrl + Alt + F1` … `F12` | DRM/KMS bare-metal sessions |
| Exit NEON DE Session | `Ctrl + Alt + Escape` | |

---

## Window Management & Auto-Tiling

| Action | Shortcut | Notes |
| --- | --- | --- |
| Switch Windows | `Alt + Tab` | |
| Close Focused Window | `Super + Q`, `Alt + Q` | |
| Maximize / Restore Window | `Super + M`, `Super + Up` | In floating/snap mode |
| Unmaximize / Minimize Window | `Super + Down` | In auto-tiling mode, unmaximizes focused window |
| Minimize Window | `Super + H` | |
| Restore Last Minimized Window | `Super + Shift + H` | |
| Snap Window Left / Right | `Super + Left` / `Super + Right` | In floating/snap mode |
| Gather All Windows to Display Center | `Super + C`, `Super + Shift + C` | Pulls off-screen & scattered windows smoothly into the middle of the screen |
| Toggle Fullscreen | `Super + F`, `Super + F11` | |
| Toggle Floating / Tiled State | `Super + Shift + F` | |
| Toggle Auto-Tiling | `Super + T` | |
| Cycle Tiling Layout | `Super + Shift + T` | Dwindle / Master-Stack |
| Toggle Split Orientation | `Super + J` | |
| Directional Window Focus (Tiling) | `Super + Left / Right / Up / Down` | When auto-tiling is enabled |
| Swap Tiled Windows Directionally | `Super + Shift + Left / Right / Up / Down` | |
| Promote Window to Master | `Super + Shift + Return` | |
| Resize Tile Split Ratio | `Super + Ctrl + Left / Right / Up / Down` | |
| Reset Tile Split Ratios | `Super + Ctrl + 0`, `Super + Ctrl + =` | |
| Move Window with Mouse | `Super + Left-Drag` | `Alt + Left-Click` stays free for apps |
| Resize Window or Tiling Divider | `Super + Right-Drag` | Quadrant-smart edge resize (`Alt + Right-Click` stays free for apps) |

---

## Workspaces

| Action | Shortcut | Notes |
| --- | --- | --- |
| Switch to Workspace 1–10 | `Super + 1` … `0` | Also supports Numpad `1`–`0` (NumLock on or off) |
| Next / Previous Workspace | `Ctrl + Alt + Right` / `Left`, `Super + PgDn` / `PgUp` | |
| Move Window to Next / Previous Workspace | `Ctrl + Alt + Shift + Right` / `Left`, `Super + Shift + PgDn` / `PgUp` | |

---

## Touchpad Gestures (3-Finger)

| Gesture | Action |
| --- | --- |
| 3-Finger Swipe Left / Right | Switch to Next / Previous Workspace |
| 3-Finger Swipe Up | Open App Drawer |
| 3-Finger Swipe Down | Close App Drawer |

---

## Quick Look (NEON Files & NEON Desktop)

Preview images, audio/music (with playback & album art), video, multi-page PDFs, source/text files, archives, folders, and file metadata without leaving Files or Desktop. (`Ctrl + Space` is scoped so code editors/apps keep their own `Ctrl + Space` bindings.)

| Action | Shortcut / Input |
| --- | --- |
| Open / Close Quick Look (NEON Files) | `Ctrl + Space`, `Space`, or Right-click → **Quick Look** |
| Open / Close Quick Look (Desktop) | Select desktop item(s) + `Space` / `Ctrl + Space`, or Right-click → **Quick Look** |
| Multi-Select on Desktop | `Ctrl + Click` items |
| Switch Next / Previous File | `Right` / `Left` / `Up` / `Down` arrows |
| Toggle Compact / Expanded Size | `F` |
| Open File with Default App | `Enter` |
| Play / Pause Audio or Video | `P`, `K` |
| Turn PDF Pages | `PageUp` / `PageDown` |
| Close Preview | `Esc`, `Space`, `Ctrl + Space`, or click outside the card |

---

## Shell Overlay Controls

- **Spotlight**: `Up` / `Down` or `Ctrl + N` / `Ctrl + P` navigate results, `Tab` / `Shift + Tab` cycle filter chips, `Enter` opens selection, `Ctrl + C` copies math calculation result, `Esc` closes.
- **App Drawer**: `Tab` / `Shift + Tab` cycle category tabs, `Esc` clears search or closes drawer.
- **Workspaces Exposé**: `Left` / `Right` / `Up` / `Down` (`H` / `L`) switch desktops, `+` / `=` adds a desktop, `1`–`9` jumps to a desktop, `Esc` closes.
- **Screenshot & Screen Record**: `Enter` / `Space` captures or stops recording, `Esc` cancels.
- **Context Menus**: `Up` / `Down` / `Home` / `End` move focus, `Right` / `Left` open/close submenus, `Enter` / `Space` activate item, `Esc` closes.
- **Quick Settings & Power Menu**: `Esc` closes (or steps back from confirmation); `Enter` confirms selected power action.
