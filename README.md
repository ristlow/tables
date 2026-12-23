## Tables

Tables is a minimal, native spreadsheet app for macOS. It's like Apple Notes for Excel.

- Over 100 of the functions you already know, from `SUM` and `IF` to `XLOOKUP`.
- Currency, percent and date formats, text styles, and cell colors.
- Sorting, filling, and undo.
- CSV import and export.
- Keep each table on your Mac, in iCloud Drive, or in a folder on a drive like Dropbox.
- A built-in MCP server, so you can modify tables from Claude or ChatGPT.

Tables is written in Rust with [Rune](https://github.com/anomalyco/rune).

<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset="assets/screenshot-dark.png">
<img src="assets/screenshot-light.png" width="750" alt="Tables showing a monthly budget">
</picture>
</p>

## Installing Tables

[Download the official release](https://github.com/taylorotwell/tables/releases/latest/download/Tables.zip), unzip it, and move it to your Applications folder. It requires a Mac with Apple silicon.

To try the [additions in this fork](#additions-in-this-fork), run `scripts/mac-app.sh` and open `dist/Tables.app`. Both versions use the same local library.

## Connecting Your Agents

Tables speaks [MCP](https://modelcontextprotocol.io), so an agent can read, create and edit your tables while you watch. Command-Z takes back an agent's edits. Agents can move tables to Recently Deleted and restore them for 30 days.

To add Tables to Claude Code:

```bash
claude mcp add --scope user tables -- /Applications/Tables.app/Contents/MacOS/Tables mcp
```

To add Tables to Codex:

```bash
codex mcp add tables -- /Applications/Tables.app/Contents/MacOS/Tables mcp
```

Then ask for something like "Make a table comparing these three quotes". Tables opens by itself if it is closed.

## Additions in This Fork

<picture>
<source media="(prefers-color-scheme: dark)" srcset="assets/features-dark.png">
<img src="assets/features-light.png" width="924" alt="An iCloud project and its status dropdown beside local and Dropbox tables, matching colors in the formula bar and grid, a formatted range returned over MCP, and options to restore tables or leave the iCloud folder empty.">
</picture>
