# Wox.Plugin.Obsidian

Sandboxed Rust/WASM Wox plugin to search and open notes in your Obsidian vaults on macOS, Windows, and Linux.

![](images/screenshot.png)

## Features

- Auto-detects Obsidian vaults (via on-demand read permission for `obsidian.json`) or uses vault directories configured in plugin settings
- Searches notes with Wox's fuzzy + pinyin matcher and shows recently modified Markdown notes when query is empty
- Renders Markdown previews (with YAML front-matter tags and embedded `![[image]]` resolution), image previews, and PDF file previews
- Opens notes directly via `obsidian://open`, opens containing folders, and copies file paths

## Build & Package

```bash
rustup target add wasm32-wasip1
make test
make package
```
