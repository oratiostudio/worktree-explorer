# Icons

The Worktree Explorer mark, "Parallel Worktree Fork": a dark anodized squircle holding a white main trunk that forks
into two parallel worktree lanes. The lower lane ends in a `#3291FF` blue node, the worktree being inspected. It follows the
Oratio suite Tactile Hardware style (machined metal tile, inset well, glossy blue indicator).

| File | Use |
| --- | --- |
| `app-icon.svg` | Master app icon (macOS-style rounded square with a transparent margin) |
| `app-icon-1024.png` | The master rendered at 1024 px; the input for `tauri icon` |
| `glyph.svg` | One-color mark with no background; uses `currentColor`, for menus, trays and docs |
| `favicon.svg` | Bolder, full-bleed variant for small sizes (copied to `public/`) |

Regenerate the platform icons in `src-tauri/icons` (and the VS Code extension's `media/icon.png`, a copy of
`128x128.png`) after changing the master:

```bash
npx tauri icon assets/icons/app-icon-1024.png
```
