## Tables

Tables is a minimal, native spreadsheet app for macOS. It's like Apple Notes for Excel.

This fork of [Taylor Otwell’s Tables](https://github.com/taylorotwell/tables) adds per-table locations, searchable dropdowns, color-coded formula references and new MCP tools. [See the features together](#feature-gallery).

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
<img src="assets/screenshot-light.png" width="750" alt="The original Tables app showing a monthly budget">
</picture>
</p>

## Installing Tables

To build this fork, clone it on an Apple silicon Mac with Rust and Xcode installed. Run `scripts/mac-app.sh` from the repository root. It creates `dist/Tables.app`, signed for your Mac.

The [official Tables download](https://github.com/taylorotwell/tables/releases/latest/download/Tables.zip) contains the upstream version. Both builds use the same local library. Quit Tables and back up your tables before switching builds.

## Keeping Tables

Point to the count beside a location and click + to make a table there. Drag a table to move it, or hold Option as you drag to copy it. Opening a drive leaves your other tables where they are.

Tables uses a folder called `Tables` in iCloud Drive. On other drives, you can also right-click the drive and choose Add Folder. Use Locations at the bottom of the sidebar to show or hide a drive or folder. Hidden tables keep syncing.

## Dropdowns

Enter `=SELECT("Todo", "In Progress", "Done")` in a cell. Click **Select…** to see the options and start typing to narrow the list. Use the arrow keys and Return to choose, or Escape to cancel. Click the arrow to change a choice or press Delete to clear it. Double-click the cell or use the formula bar to edit the list.

Use `=SELECT(A1:A12)` to take the options from other cells. The list updates as you edit them and skips blanks and duplicates. You can mix the two forms, as in `=SELECT("None", $A$1:$A$12)`. The dollar signs keep the range fixed when you fill down.

The cell counts as blank until you pick an option. Other formulas use the value you picked, so `=COUNTIF(B2:B20, "Done")` counts finished tasks. If a choice disappears from the list, Tables keeps your value and shows a warning.

Sorting a column of dropdowns with the same options follows their list order. Outdated choices follow the listed options, then blanks. A column with different lists or a mix of dropdowns and other values uses the usual sort order.

## Connecting Your Agents

Tables speaks [MCP](https://modelcontextprotocol.io), so an agent can read, create and edit your tables while you watch. Command-Z takes back cell edits and table deletions.

Choose **Tables → Connect to AI…** to connect or disconnect Claude or ChatGPT, then restart that app. Tables also shows a shortcut in the sidebar when it finds a supported app in Applications. Hiding a location stops connected apps from accessing its tables through MCP. Collapsing it leaves access unchanged.

`list_tables` includes visible locations, even empty ones, and each table’s last edit time. Pass a location’s ID as `location_id` to `create_table` to choose where to save. Like New Table, it defaults to On This Mac or, if hidden, the only location shown. If several remain, choose one first.

Use `read_table` on one dropdown cell to see its `options`, or read a range for `options_by_cell`. Adjacent dropdowns with the same options share a key such as `B2:B5`. A read includes up to 5,000 option labels, counting each group once. If any lists are shortened, `option_count` or `option_counts` gives their full sizes. Reads and edits flag outdated choices in `missing_choices`, keyed by cell. An edit reports up to 100 across the table and includes `missing_choice_count` if there are more.

In the `rows` passed to `create_table` or `write_cells`, use `{"formula":"=SELECT($A$2:$A$6)","choice":"Todo"}` to create a dropdown with an initial choice. To change it later, write the option itself or an empty string to clear the choice. An invalid choice leaves the entire edit unapplied. The error lists up to 100 options, including ones supplied in that edit.

When two options look alike, `option_values` gives their underlying values by range. For example, in `=SELECT("7", 7)`, write `"7"` to pick the text or `7` to pick the number. A listed option like `"=A1"` takes precedence over replacing the dropdown with a formula.

`format_cells` takes one range and style, or a list of them in `formats`. Tables checks the whole list first, then applies it in order. If a style is invalid, the error points to the field, such as `formats[1].fill` for the second entry, and nothing changes. Command-Z undoes the batch in one step.

```json
{
  "table": "budget",
  "formats": [
    { "range": "A1:D1", "bold": true, "fill": "Green" },
    { "range": "B2:D8", "format": "Currency" }
  ]
}
```

`screenshot_table` returns a PNG of the grid so an agent can check the layout. It draws the saved entries and any committed edits without capturing the screen or switching tables. Pass a `range` to see a particular area. A large table comes back a section at a time, with the range shown in the image.

`sort_rows` leaves the header and closing total in place when it chooses the range. Pass an explicit range for a different selection. Inserting or deleting rows or columns returns the affected `range`, such as `3:4` or `B:D`.

After an edit, `errors` lists current formula errors, if any. Check `new_errors` for errors that appeared or changed kind. An error that simply moved with its cell stays out of `new_errors`. Each list shows up to 100 cells independently, and `new_errors` is `{}` when nothing new went wrong.

`delete_table` moves one table to Recently Deleted for 30 days. For a synced table, this also removes the file from the drive. `list_deleted_tables` shows the used range, last edit, deletion time and days left for each recoverable table in a visible location. Times are in UTC. `restore_table` puts one back in its original location. Only you can delete a table permanently before the 30 days are up, from Recently Deleted in Tables.

The commands below assume you have moved the build you want to use to Applications.

To add Tables to Claude Code:

```bash
claude mcp add --scope user tables -- /Applications/Tables.app/Contents/MacOS/Tables mcp
```

To add Tables to Codex:

```bash
codex mcp add tables -- /Applications/Tables.app/Contents/MacOS/Tables mcp
```

Then ask for something like "Make a table comparing these three quotes". Tables opens by itself if it is closed.

## Feature Gallery

View the examples at full size in [light mode](assets/features-light.png) or [dark mode](assets/features-dark.png).

<picture>
<source media="(prefers-color-scheme: dark)" srcset="assets/features-dark.png">
<img src="assets/features-light.png" width="924" alt="An iCloud project and its status dropdown beside local and Dropbox tables, matching colors in the formula bar and grid, a formatted range returned over MCP, and options to restore tables or leave the iCloud folder empty.">
</picture>
