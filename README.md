# Wox.Plugin.Obsidian

Sandboxed Rust/WASM Wox plugin to search, edit, and manage notes in your Obsidian vaults on macOS, Windows, and Linux.

![](images/screenshot.png)

## Features

- **Auto-detect & Configure Vaults**: Discovers Obsidian vaults via on-demand read permission for `obsidian.json` or uses vault directories configured in plugin settings
- **Standalone Markdown Editor Window**: Open any Markdown note in a WoxView editor window with:
  - Collapsible Vault & folder directory tree sidebar, inline search (`Cmd/Ctrl+P`), and keyboard navigation
  - Markdown source & rich text view toggle (`Cmd/Ctrl+E`), formatting toolbar, zoom (`Cmd/Ctrl +/-/0`), and always-on-top pin (`Cmd/Ctrl+Shift+P`)
  - `[[wikilink]]` navigation, favorites (`Cmd/Ctrl+1..9`), and MD / Plain Text export
- **Fine-grained Vault Management (`filesystem_write`)**:
  - Least-privilege onboarding (read-only first); prompts for `ReadWrite` vault permission only when editing, creating, renaming, moving, or trashing notes/folders
  - Conflict-safe saving with `ExpectedVersion` optimistic concurrency checks
  - Drag-and-drop or panel-based note moving, inline note/folder creation & renaming, and safe Trash deletion
- **Quick Capture & Commands**:
  - `ob new` to create and open a new Markdown note
  - `ob refresh` to re-detect and re-index vaults
  - Selection capture (`querySelection`) to save selected text directly into a new Obsidian note
- **Previews & Homepage Widget**: Renders Markdown previews (with YAML front-matter tags and `![[image]]` embeds), image/PDF previews, and a Recent Notes widget

## Build & Package

```bash
rustup target add wasm32-wasip1
make test
make package
```
