# Contributing to Leafstack

Thanks for your interest! Leafstack is a young project, so bug reports and small fixes are as welcome as new features.

## Reporting a bug

[Open an issue](https://github.com/XERELE-MDK/Leafstack/issues/new/choose) with the steps to reproduce it. Starting Leafstack from a terminal often shows a useful message.

Do not attach a private PDF. If the bug depends on a file, say how it was made, or find a public one that shows the same problem.

## Building

See [Install from source](README.md#from-source) for the requirements. Then:

```bash
cargo build --release
```

Run your build with a separate session, so that your own tabs are never touched:

```bash
XDG_DATA_HOME=/tmp/leafstack-test dbus-run-session target/release/leafstack some-copy.pdf
```

Use copies of your PDFs: annotations are written into the file.

## Before opening a pull request

```bash
cargo test --release
```

- For anything bigger than a small fix, open an issue first, so we can agree on the direction.
- Keep each pull request about one thing, and say how you tested it.
- A screenshot helps for any visible change.
- Contributions are published under the project licence, AGPL-3.0-or-later.

## Finding your way in the code

| File | Role |
| --- | --- |
| `src/app.rs` | Window, tabs, groups, workspaces, shortcuts |
| `src/sidebar.rs` | Vertical tab bar |
| `src/view.rs`, `src/select.rs`, `src/draw.rs` | Page display, mouse and gestures, drawing tools |
| `src/mark.rs` | What an annotation is |
| `src/worker.rs` | One process per PDF, and the messages exchanged with it |
| `src/engine.rs` | Everything that touches MuPDF: rendering, text, saving |
| `src/session.rs` | SQLite session and annotation journal |
| `src/lang.rs` | Interface languages |

Comments in the code are in French for now. Yours can be in English.

Two rules protect people's files:

1. **Never modify a PDF in place.** Every change goes through `Engine::edit`, which works on a copy, checks it, then swaps it in atomically.
2. **Never lose an annotation.** It is written to the journal before the PDF is changed, and replaying it must be harmless.

Every visible text goes through `tr("English", "Français")` or `trf!`. If you do not speak French, write the English text twice and mention it in the pull request.

## Ideas

Pick one, or [suggest your own](https://github.com/XERELE-MDK/Leafstack/issues/new/choose). Items marked with a star are good first contributions.

**Features**

- Page rotation ⭐, two-page view, thumbnails
- Reopen the last closed tab ⭐
- Search in every PDF of a workspace
- Edit a text note after it has been placed
- Export highlights and notes to Markdown
- Open password-protected PDFs
- Tests for saving and undoing in `src/engine.rs` ⭐
- Packages for other distributions

**Interface**

- A welcome screen with recent PDFs, instead of an empty window ⭐
- A dark reading mode for white pages
- A preview when hovering a tab
- A menu for search, print and full screen, which only have shortcuts today ⭐
- Custom keyboard shortcuts
- Moving through the sidebar with the keyboard
- More interface languages ⭐
