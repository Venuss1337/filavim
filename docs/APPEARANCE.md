# Appearance

**Fathom Dark** is FilaVim’s default. Its translucent editor, explorer and status surfaces sit over a procedural aurora. Fathom and Cyberdream offer **Dark**, **Muted**, and **Light** variants. Rosé Pine Moon uses its Moon palette.

## Theme and font

Switch palettes from the command bar with `:set theme.name=fathom`, `:set theme.name=cyberdream` or `:set theme.name=rose-pine-moon`. Use `:set theme.variant=muted` to change the variant. The equivalent TOML settings are `name` and `variant` in `[theme]`. When both are present, `theme.name` takes precedence over the older top-level `theme_name`. Existing Rosé Pine Moon role overrides using `#rrggbb` remain supported.

`theme.saturation` accepts 0–1 and `theme.italic_comments` controls comment styling. The editor uses bundled **Agave Nerd Font Mono** for code and icons and the system UI font for chrome. `font_size` defaults to 18 and accepts 8–48. See the [font provenance and license](../assets/fonts/README.md).

## Wallpaper and glass

Without a custom image, the aurora is generated in the app. Set `background.image` to a local PNG, JPEG or WebP to use a wallpaper. Relative paths resolve from the configuration directory. Use `:BackgroundReload` after replacing the image on disk.

- `background.fit` sets how the image fills the window. Choose `cover` for a centered crop, `contain` to keep the whole image visible, or `stretch` to fill both dimensions.
- `background.opacity` blends the image with the palette base. `background.overlay_opacity` controls the readability tint. Increase it for bright or busy artwork.
- `background.blur` controls wallpaper frosting from 0 to 64 and defaults to 14. Wallpaper is rendered as a static image. Files must be regular local files up to 64 MiB, 32 megapixels, and 16,384 pixels per dimension. Invalid images fall back to the palette base and report an error.
- `theme.surfaces.editor_opacity`, `popup_opacity` and `sidebar_opacity` control individual surfaces. Opacity values range from 0 to 1. Text stays opaque. Set `theme.transparent=false` for opaque panels or `background.enabled=false` for a solid backdrop.

## Cursor motion

FilaVim adapts Neovide’s four-corner spring motion. Short horizontal moves use a faster spring for typing and Backspace. Longer moves can stretch in the direction of travel. Motion affects only the drawn caret. Editing and hit testing use the logical cursor.

| Setting in `[cursor]` | Default | Effect |
| --- | --- | --- |
| `enabled`, `smooth` | `true` | Both must be enabled for animation |
| `duration_ms` | `150` | Standard spring response, 16–250 ms |
| `short_duration_ms` | `40` | Short response, 16–250 ms and capped by the standard duration |
| `trail_size` | `1.0` | Difference between leading and trailing corner durations, 0–1 |
| `smear` | `true` | Use directional deformation. Disable for rigid motion |
| `animate_in_insert_mode` | `true` | Allow animation while inserting |
| `fps` | `120` | Cap cursor animation redraw requests, 24–120 |
| `reduced_motion` | `false` | Use a static caret and remove entrance motion from floating controls and toasts |

Run `:set cursor.reduced_motion=true` to reduce motion. See the [configuration example](../config.example.toml) for the corresponding TOML. Credits and palette sources are in the [third-party notices](../THIRD_PARTY_NOTICES.md).
