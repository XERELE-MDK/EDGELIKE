# Leafstack

A lightweight native PDF reader for Linux, built to replace Microsoft Edge for reading PDFs. Written in Rust with GTK 4 and MuPDF. The interface is in English, or in French on a French system.

![A course with highlighted text, a pen drawing and a text note](docs/screenshots/annotate.png)

## Features

- Vertical tabs, collapsible coloured groups and workspaces
- Split view of two PDFs: pick, swap or drop a PDF on either side, each one keeping its own group
- Text selection with a small action bar: copy, search, highlight
- Highlights saved in the PDF, in the colour of your choice; removal and undo
- Pen, highlighter that also works on scans, eraser and text notes, all saved in the PDF
- Clickable links, with a way back
- Text search that ignores case and accents
- Table of contents, zoom, go to page, full screen, printing
- Custom colours for the window, the area behind the pages, the active tab, the highlighter and the groups
- Import of the PDFs open in Microsoft Edge, with their groups, split views and workspaces

## Screenshots

| Select, then copy, search or highlight | Two PDFs side by side |
| --- | --- |
| ![Text selection with its action bar](docs/screenshots/select.png) | ![Split view](docs/screenshots/split.png) |

| Your own colours |
| --- |
| ![Light theme with the colour menu open](docs/screenshots/colors.png) |

## Resource use and data safety

- Each open PDF is rendered by its own process, which stops after 60 seconds of inactivity and restarts on demand.
- The session (tabs, groups, workspaces, positions) is stored in SQLite and restored at startup.
- A PDF is never edited in place: the change is made on a copy, checked, then swapped in atomically. The original is backed up once in `~/.local/share/leafstack/backups`.
- Annotations are logged before being applied, and replayed after a crash.

## Install

On Arch Linux, install the package from the [latest release](https://github.com/XERELE-MDK/Leafstack/releases/latest) with `sudo pacman -U`, or build it yourself:

```bash
git clone https://github.com/XERELE-MDK/Leafstack.git && cd Leafstack/packaging/aur && makepkg -si
```

### From source

Requirements: a recent Rust toolchain, GTK 4.14 or later, GLib development tools (`glib-compile-resources`), SQLite, and a C/C++ compiler with Clang (to build MuPDF).

```bash
tools/install.sh
```

This installs the program in `~/.local/bin`, with its icon and menu entry. Add `--default` to also make it the default PDF reader.

## Import from Edge

Close Leafstack first. The Edge profile is only read, never modified.

```bash
python3 tools/import_edge.py --dry-run
```

Remove `--dry-run` to import.

## Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl+O`, `Ctrl+T` | Open a PDF |
| `Ctrl+W` | Close the tab |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next, previous tab |
| `Ctrl+D` | Split view: choose the second PDF, or leave the split |
| `Ctrl+E` | Go to the other half |
| `Ctrl+B` | Pin the sidebar |
| `Ctrl+M` | Table of contents |
| `Ctrl+F`, `Ctrl+G` | Search, next result |
| `Ctrl++`, `Ctrl+-`, `Ctrl+0`, `Ctrl+wheel` | Zoom in, zoom out, fit width (a two-finger pinch zooms too) |
| `Ctrl+C` | Copy the selected text |
| `Ctrl+H` | Highlighter: dragging highlights directly |
| `Ctrl+J`, `Ctrl+K`, `Ctrl+L` | Pen, eraser, text note (`Esc` to put the tool away) |
| `Ctrl+Z` | Undo the last annotation or removal |
| `Ctrl+P` | Print |
| `Alt+Left` | Back to where you were before a link |
| `F11` | Full screen |

Drag over text to select it, double-click for a word, triple-click for a line. Right-click an annotation to remove it.

## Contributing

Bug reports, ideas and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) explains how to build, test and find your way in the code.

## License

[AGPL-3.0-or-later](LICENSE), as required by MuPDF. Icons come from [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons), under the [MIT license](data/icons/LICENSE).
