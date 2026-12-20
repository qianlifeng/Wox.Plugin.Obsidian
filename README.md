# Wox.Plugin.Obsidian

Sandboxed Rust/WASM Wox plugin to search, edit, and organize notes in your Obsidian vaults on macOS, Windows, and Linux.

> Requires Wox **2.5.3** or newer.

![Wox Obsidian Launcher](images/screenshot.png)

## Install

```bash
wpm install obsidian
```

Or download the latest `wox.plugin.obsidian.wox` from [Releases](https://github.com/qianlifeng/Wox.Plugin.Obsidian/releases) and open it with Wox.

## Features

### Instant Search, Refinements & Rich Previews

- **Auto-detect & configure vaults**: Discovers Obsidian vaults via on-demand read permission for `obsidian.json`, or uses vault directories configured in plugin settings.
- **Smart fuzzy search**: Searches note titles, YAML `aliases`, `tags`, and folder paths. Type `#<tag>` for dedicated tag search.
- **Query refinements**: Filter by **Folder** (`Cmd/Ctrl+Shift+T`) and **Tag** (`Cmd/Ctrl+Shift+K`), switch grouping between **By Time** and **By Folder** (`Cmd/Ctrl+Shift+G`), and toggle **Favorites** (`Cmd/Ctrl+Shift+S`).
- **Rich previews**: Renders Markdown previews with YAML frontmatter tag chips, `![[image]]` embeds, and image/PDF previews.

### Standalone Markdown Editor & Obsidian Syntax

Open any Markdown note in a standalone WoxView editor window (`Enter` by default, or `Cmd/Ctrl+Enter` to open in Obsidian). Switch seamlessly between **Rich Text** and **Markdown Source** (`Cmd/Ctrl+E`) with lossless round-trip serialization.

![Standalone Editor with Obsidian Syntax and Properties](images/editor-obsidian-syntax.png)

| Syntax | Example | Editor Support |
| --- | --- | --- |
| **Callouts** | `> [!tip]+ Title` / `> [!warning]-` | Color-coded cards for `note`, `tip`, `warning`, `info`, `success`, `danger`, `failure`, `question`, `example`, `quote`, `abstract`, `todo`, `bug`; **foldable** (`+`/`-`) and **nested** callouts |
| **Wikilinks** | `[[Note]]`, `[[Note\|Alias]]`, `[[Folder/Note#Heading]]` | Clickable navigation, live `[[` autocomplete (with alias support), and click-to-create missing notes |
| **Note Embeds** | `![[Note]]`, `![[Note#Heading]]`, `![[Note\|Title]]` | Live transcluded cards with heading extraction and jump-to-source |
| **Image Embeds** | `![[image.png\|300]]`, `![[image.png\|alt\|300x200]]` | Cached local and `![[...]]` image rendering with width scaling |
| **YAML Properties** | `tags`, `aliases`, `status`, `[[Link]]`, booleans | Visual **Properties** panel for Text, List, Checkbox, and clickable `[[wikilink]]` fields, with Source fallback for complex YAML |
| **Inline Tags** | `#tag`, `#nested/tag` | Styled tag chips that jump straight into filtered tag search |
| **Highlights** | `==highlighted text==` | Highlighted spans preserved verbatim on save |
| **Comments** | `%%inline%%` and multi-line `%%` blocks | Styled/collapsed comment cards preserved verbatim on save |
| **Footnotes** | `[^1]` and `[^1]: definition` | Interactive footnote badges and definitions preserved on save |

Additional editor capabilities include a toggleable formatting toolbar, zoom controls (`Cmd/Ctrl +/-/0`), always-on-top pin (`Cmd/Ctrl+Shift+P`), and **Markdown / Plain Text** export.

### Vault Sidebar, Backlinks & Safe File Management

![Vault Sidebar and Backlinks](images/editor-sidebar-backlinks.png)

- **Collapsible multi-vault sidebar (`Cmd/Ctrl+B`)**: Browse vaults and folders as a tree, inline note search (`Cmd/Ctrl+P`), **Favorites** (`Cmd/Ctrl+1..9`), and a live **Backlinks** section.
- **Navigation history**: Step back and forward across visited notes (`Cmd/Ctrl+Alt+Left/Right`).
- **Least-privilege sandbox (`filesystem_write`)**: Read-only onboarding first; prompts for `ReadWrite` vault permission only when editing, creating, renaming, moving, or trashing notes/folders.
- **Conflict-safe saving**: Uses `ExpectedVersion` optimistic concurrency checks and prompts to **Reload from Disk** or **Overwrite** if a file changes outside Wox. Files over 4 MiB open read-only to prevent truncation.
- **File operations**: Drag-and-drop note moving, inline note/folder creation & renaming, and safe system Trash deletion.

### Commands, Templates & Homepage Widgets

- `ob` — browse Favorites and recent notes (grouped by time or folder)
- `ob #<tag>` — filter notes by tag
- `ob new [title]` — create and open a new Markdown note
- `ob refresh` — re-detect and re-index all authorized vaults
- **Selection capture (`querySelection`)**: save selected text from any app directly into a new Obsidian note
- **Deep links**: open, toggle, or create notes via Wox deep-link actions
- **Frontmatter templates**: configure **New Note Frontmatter Template** in plugin settings with `{{title}}`, `{{date}}`, `{{time}}`, `{{datetime}}`, and **Template UTC Offset**
- **Homepage widgets**: **Recent Obsidian Notes** and **Favorite Obsidian Notes** (with optional vault filter)

## Keyboard Shortcuts

### Launcher

| Shortcut | Action |
| --- | --- |
| `Enter` | Open note (Editor Window or Obsidian app per setting) |
| `Cmd/Ctrl + Enter` | Open with the alternate mode |
| `Cmd/Ctrl + Shift + T` | Filter by Folder |
| `Cmd/Ctrl + Shift + K` | Filter by Tag |
| `Cmd/Ctrl + Shift + G` | Group By Time / By Folder |
| `Cmd/Ctrl + Shift + S` | Toggle Favorites filter |

### Editor Window

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl + B` | Toggle Vault & Backlinks sidebar |
| `Cmd/Ctrl + P` | Search notes inside editor |
| `Cmd/Ctrl + E` | Toggle Rich Text / Markdown Source |
| `Cmd/Ctrl + N` | Create a new note |
| `Cmd/Ctrl + Shift + P` | Toggle always-on-top pin |
| `Cmd/Ctrl + Alt + Left / Right` | Navigate back / forward |
| `Cmd/Ctrl + 1..9` | Open favorited note |

## Build & Package

```bash
rustup target add wasm32-wasip1
make test
make package
```
