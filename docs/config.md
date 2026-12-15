# Config file

## Where imvr looks for the config file

imvr uses the first readable path in this list:

1. `$imvr_config`
2. `$XDG_CONFIG_HOME/imvr/config`
3. `$HOME/.config/imvr/config`
4. `/etc/imvr/config`

imvr skips a candidate whose variable is unset or empty.

If no path is readable, imvr starts with the defaults below.
imvr reads only the first file it finds.

## File format

The file is an ini file.

- A section starts with a `[name]` line.
- An entry is `name = value`. The first `=` or `:` separates the name from
  the value. Spaces around the name and the value are removed.
- A line that starts with `;` or `#`, after optional spaces, is a comment.
- A `;` that follows a space or tab starts an inline comment. A `#` inside
  a value is part of the value.
- An indented line after an entry is another entry with the same name and
  the indented text as its value.
- A UTF-8 byte order mark and CRLF line endings are accepted. Bytes that
  are not UTF-8 become U+FFFD.
- A section can appear more than once. The entries add up.
- Lines have no length limit.

> [!WARNING]
> Because ` ;` starts a comment, `x = close ; next` binds `x` to `close`
> only. Write `x = close;next` to bind two commands.

## Sections

| Section | Content |
| --- | --- |
| `[options]` | Settings. See [Options](#options). |
| `[aliases]` | `alias = command`. See [Aliases](#aliases). |
| `[binds]` | `keys = commands`. See [Binds](#binds). |

An entry before the first section, or in any other section, is an error.

## Options

| Option | Value | Default |
| --- | --- | --- |
| `background` | `checks` or six hex digits, with an optional `#` | `000000` |
| `fullscreen` | boolean | `false` |
| `height` | integer | `720` |
| `initial_pan` | two integers, in percent | `50 50` |
| `list_files_at_exit` | boolean | `false` |
| `loop_input` | boolean | `true` |
| `overlay` | boolean | `false` |
| `overlay_background_alpha` | two hex digits, with an optional `#` | `c3` |
| `overlay_background_color` | six hex digits, with an optional `#` | `000000` |
| `overlay_font` | `family:size` | `Monospace:24` |
| `overlay_position_bottom` | boolean | `false` |
| `overlay_text` | template | see [Templates](#templates) |
| `overlay_text_alpha` | two hex digits, with an optional `#` | `ff` |
| `overlay_text_color` | six hex digits, with an optional `#` | `ffffff` |
| `recursive` | boolean | `false` |
| `scaling_mode` | `none`, `shrink`, `full`, or `crop` | `full` |
| `slideshow_duration` | seconds, decimals allowed | `0` |
| `suppress_default_binds` | boolean | `false` |
| `title_text` | template | see [Templates](#templates) |
| `upscaling_method` | `linear` or `nearest_neighbour` | `linear` |
| `width` | integer | `1280` |

### Value rules

The [command-line options](command-line.md#options) that override these
options read their values by the same rules.

- Booleans: `1`, `yes`, `true`, and `on` are true. `0`, `no`, `false`,
  and `off` are false. Case matters. Any other text is an invalid value.
- Integers: imvr reads a leading integer. `800px` reads as 800. Text
  without a leading integer reads as 0.
- `slideshow_duration` reads a leading decimal number. `2.5s` reads as 2.5.
  Text without a number reads as 0. A duration of 0 disables the
  slideshow.
- `initial_pan` reads two integers. 0 shows the left or top edge of an
  image larger than the window, 100 the right or bottom edge. With one
  integer, the vertical factor is 0.
- `overlay_font` splits on the first `:`. Without `:`, the size is 24. A
  size that is not a whole number is an invalid value. imvr resolves the family with `fc-match`. Without `fc-match`, imvr scans
  the installed fonts. If no font loads, imvr draws neither the overlay
  nor the console.
- `width` and `height` are the size imvr asks for. A tiling compositor can
  choose another size.

### suppress_default_binds

When `suppress_default_binds` is true:

- imvr does not load the [default binds](keys.md#default-binds).
- imvr drops every `[binds]` entry read earlier in the same file.

A later `suppress_default_binds = false` does not undo a true value.

### Templates

`title_text` and `overlay_text` are templates. imvr expands them on every
title update and every overlay redraw.

The default `overlay_text`:

```text
[${imvr_current_index}/${imvr_file_count}] [${imvr_width}x${imvr_height}] [${imvr_scale}%] $imvr_current_file [$imvr_scaling_mode]
```

The default `title_text` is `imvr - ` followed by the default
`overlay_text`.

The expansion rules:

- Unquoted spaces and tabs separate words. imvr joins the words with one
  space.
- Single quotes, double quotes, and backslashes work as in a shell.
- `$name` and `${name}` expand to an `imvr_*` variable or to the process
  environment. An unset variable is empty.
- `$$` expands to the viewer's process id.
- `$(...)`, backquotes, `~`, arithmetic, and `${name:-default}` forms run
  through `sh`.
- Unquoted `|`, `&`, `;`, `<`, `>`, `(`, `)`, `{`, `}`, and newline are
  errors.
- Globs are not matched. After an unquoted `*`, `?`, or `[`, spaces stay
  as written.

imvr runs `sh` only for a template that needs it. The default templates
expand without a shell.

> [!WARNING]
> A template that needs `sh`, such as one with `$(...)`, runs a shell on
> every title update and overlay redraw. The viewer waits for the shell to
> finish, so a slow command freezes the viewer.

A template that fails to parse or to expand shows
`error expanding text`. A parse failure also logs the reason at startup.

See [Environment variables](environment.md) for the `imvr_*` variables.

## Aliases

Each `[aliases]` entry defines a command name:

```ini
[aliases]
first = goto 1
r = rotate by
```

Running the alias runs its value, with any arguments appended. `r 90`
runs `rotate by 90`. An alias cannot replace a command or a built-in alias.
See [Commands](commands.md#aliases) for the resolution order.

## Binds

Each `[binds]` entry binds a key sequence to commands:

```ini
[binds]
<Ctrl+r> = rotate by 90
<Ctrl+a>p = exec echo hi
x = close;next
```

- The key syntax is in [Keys and default binds](keys.md#key-syntax).
- `;` separates commands, except inside quotes or as `\;`. In the file, a
  `;` after a space starts a comment.
- imvr applies the entries in file order, after the default binds.
- An entry for keys that already have a bind replaces that bind. This
  includes default binds.
- An entry with an empty value removes the bind for those keys.
- An entry whose keys are a prefix or an extension of an existing bind is
  a conflict. For example, `g` conflicts with the default `gg`.

## Diagnostics

imvr reads the whole file, prints every problem to stderr, then decides
whether to start. Each problem prints as
`imvr: <path>: line <n>: <problem>`.

| Problem | Severity |
| --- | --- |
| `ignoring unknown option: <name>` | Warning. imvr starts. |
| `invalid value for <option>: <reason>` | Error. The option keeps its previous value. |
| `'<name>' is in unknown section '[<section>]'` | Error. |
| `section header has no closing ']'` | Error. |
| `line has no '=' or ':'` | Error. |

After an error, imvr exits with status 1.

These bind problems stop imvr with status 1:

- `imvr: invalid key combination '<keys>': <reason>`
- `imvr: key combination '<keys>' conflicts with an existing bind`

Shift with a letter arrives as the uppercase letter, so `<Shift+n>` never
matches. For such keys, imvr prints this warning, skips the entry, and
starts:

```text
imvr: invalid key combination '<Shift+n>': '<Shift+n>' never matches: Shift with a letter arrives uppercase, write <Shift+N>
```

A config path that opens but fails to read, such as a directory, stops
imvr with status 1 and this message:

```text
imvr: unable to open config file: <path>: <reason>
```
