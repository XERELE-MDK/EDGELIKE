# EDGELIKE

A lightweight native PDF reader for Linux, built to replace Microsoft Edge for reading PDFs. Written in Rust with GTK 4 and MuPDF. The interface is in French.

## Features

- Vertical tabs, collapsible coloured groups and workspaces
- Split view of two PDFs
- Text highlighting saved in the PDF, in the colour of your choice, and highlight removal
- Text search that ignores case and accents
- Table of contents, zoom, go to page
- Custom colours for the window background, the active tab, the highlighter and the groups
- Import of the PDFs open in Microsoft Edge, with their groups, split views and workspaces

## Resource use and data safety

- Each open PDF is rendered by its own process, which stops after 60 seconds of inactivity and restarts on demand.
- The session (tabs, groups, workspaces, positions) is stored in SQLite and restored at startup.
- A PDF is never edited in place: the change is made on a copy, checked, then swapped in atomically. The original is backed up once in `~/.local/share/edgelike/backups`.
- Highlights are logged before being applied, and replayed after a crash.

## Install

Requirements: a recent Rust toolchain, GTK 4.12 or later, SQLite, and a C/C++ compiler with Clang (to build MuPDF).

```bash
tools/install.sh
```

This installs the program in `~/.local/bin`, with its icon and menu entry. Add `--par-defaut` to also make it the default PDF reader.

## Import from Edge

Close EDGELIKE first. The Edge profile is only read, never modified.

```bash
python3 tools/import_edge.py --essai
```

`--essai` is a dry run; remove it to import.

## Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl+O`, `Ctrl+T` | Open a PDF |
| `Ctrl+W` | Close the tab |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next, previous tab |
| `Ctrl+D` | Split view |
| `Ctrl+B` | Pin the sidebar |
| `Ctrl+M` | Table of contents |
| `Ctrl+F`, `Ctrl+G` | Search, next result |
| `Ctrl++`, `Ctrl+-`, `Ctrl+0` | Zoom in, zoom out, fit width |

Drag over text to highlight it. Right-click a highlight to remove it.

## License

[AGPL-3.0-or-later](LICENSE), as required by MuPDF.
