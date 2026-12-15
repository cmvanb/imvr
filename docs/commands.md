# Commands

This page lists every command that `src/command.rs` parses and what
`App::execute` in `src/app.rs` does with it.

Commands come from four places, and all of them use the same parser:

- the `:` console,
- key binds,
- `-c` on the command line,
- the IPC socket, through `imvr-msg`.

## Syntax

- A command is a name followed by arguments.
- Spaces and tabs separate tokens.
- Single quotes, double quotes, and backslash escapes work as in a POSIX
  shell. Inside double quotes, a backslash escapes only `$`, `` ` ``, `"`,
  and `\`.
- An unterminated quote is an error.
- `open`, `exec`, and `bind` keep the rest of the line as raw text, with
  its quotes, for later expansion. See each command below.
- A bind or a `bind` command can hold several commands separated by `;`.
  A `;` inside quotes or escaped as `\;` does not separate.

## Summary

| Command | Arguments | Built-in aliases |
| --- | --- | --- |
| [`next`](#next) | `[offset]` | `n`, `select_rel` |
| [`prev`](#prev) | `[offset]` | `p` |
| [`goto`](#goto) | `<index>` | `g`, `select_abs` |
| [`pan`](#pan) | `<x> <y>` | |
| [`zoom`](#zoom) | `<amount>`, `<percent>%`, or `actual` | `z` |
| [`rotate`](#rotate) | `to <angle>` or `by <angle>` | |
| [`flip`](#flip) | `horizontal` or `vertical` | |
| [`scaling`](#scaling) | `none`, `shrink`, `full`, `crop`, or `next` | `scaling_method` |
| [`upscaling`](#upscaling) | `linear`, `nearest_neighbour`, or `next` | |
| [`slideshow`](#slideshow) | `+<seconds>`, `-<seconds>`, or `<seconds>` | `ss` |
| [`background`](#background) | `checks` or a hex color | `bg` |
| [`close`](#close) | `[index]` or `all` | |
| [`open`](#open) | `[-r] <paths ...>` | `o` |
| [`exec`](#exec) | `<command>` | |
| [`bind`](#bind) | `<keys> <commands>` | |
| [`quit`](#quit) | | `q` |
| [`fullscreen`](#fullscreen) | | |
| [`overlay`](#overlay) | | |
| [`center`](#center) | | |
| [`reset`](#reset) | | |
| [`next_frame`](#next_frame) | | |
| [`toggle_playing`](#toggle_playing) | | |

Commands without arguments ignore any arguments given.

## Navigation

### next

`next [offset]`

Moves forward by `offset` images. The default is 1. A negative offset
moves back. Movement wraps around either end of the list. If `loop_input`
is false, a move past either end exits imvr, whatever the offset. Extra
arguments are ignored.

Switching images clears rotation and flip, and restarts the slideshow
timer.

### prev

`prev [offset]`

Moves back by `offset` images. The default is 1. Otherwise the same as
`next`.

### goto

`goto <index>`

Selects an image by 1-based index. `-1` is the last image, `-2` the one
before it. `0` selects the first image. An index out of range selects the
first or the last image.

## View

### pan

`pan <x> <y>`

Moves the image `x` pixels right and `y` pixels down. Negative values move
it left and up. Both values are integers in buffer pixels. The image stops
once it would leave the window entirely.

### zoom

`zoom <amount>`, `zoom <percent>%`, or `zoom actual`

- `zoom N` multiplies the scale by 1.04 to the power N. Negative N zooms
  out. N is an integer.
- `zoom N%` multiplies the scale by N/100. N is an integer.
- `zoom actual` shows the image at 100%, centered.

The scale stays between 0.1 and 100. The zoom keeps the image center in
place. An image smaller than the window on an axis moves toward the window
center on that axis.

### rotate

`rotate to <angle>` or `rotate by <angle>`

Sets or adds a clockwise rotation in degrees. The angle can have decimals.

### flip

`flip horizontal` or `flip vertical`

Mirrors the image left to right, or top to bottom.

### center

Centers the image. On an axis where the image is larger than the window,
the `initial_pan` factor places it.

### reset

Clears rotation and flip, then sizes and centers the image with the
current scaling mode.

### scaling

`scaling <none|shrink|full|crop|next>`

Sets the scaling mode and resizes the image with it.

| Mode | Effect | `$imvr_scaling_mode` |
| --- | --- | --- |
| `none` | Actual size. | `actual size` |
| `shrink` | Scale down to fit the window, never up. | `shrink to fit` |
| `full` | Scale up or down to fit the window. | `scale to fit` |
| `crop` | Scale to fill the window and crop the overflow. | `crop` |

`next` cycles `none`, `shrink`, `full`, `crop`, then back to `none`.

### upscaling

`upscaling <linear|nearest_neighbour|next>`

Sets the filter for images drawn larger than actual size. `next` switches
to the other method. Downscaling always uses trilinear filtering.
SVG images are drawn as vectors at every scale, so neither filter applies
to them.

### background

`background <checks|RRGGBB>`

Sets what is drawn behind the image: `checks` for a chequerboard, or six
hex digits with an optional `#`.

### fullscreen

Asks the compositor to toggle fullscreen.

### overlay

Toggles the overlay. See `overlay_text` in [Config file](config.md).

## Animation and slideshow

### next_frame

Shows the next frame of an animated image.

### toggle_playing

Pauses or resumes both the animation and the slideshow.

### slideshow

`slideshow +<seconds>`, `slideshow -<seconds>`, or `slideshow <seconds>`

- `+N` and `-N` add to or subtract from the duration. The current duration
  is truncated to whole seconds first. The result never goes below 0.
- `N` sets the duration.
- A duration of 0 stops the slideshow.

All values are integers. To set a fractional duration, use `-t` or
`slideshow_duration`.

## List

### close

`close`, `close <index>`, or `close all`

Removes the current image, the image at a 1-based index, or every image.
An index of 0 is an error. An index past the end removes nothing. With
more than one argument, `close` removes the current image.
Closing the current image selects the next image in the direction of the
last move. `close` restarts the slideshow timer.

### open

`open [-r] <paths ...>`

Adds paths to the list. `-r` loads directories recursively. The paths
expand like shell words:

- quotes and backslashes,
- `$var` and `${var}`, including the `$imvr_*` variables,
- `~`,
- globs such as `*.png`. A glob that matches nothing stays as written.

Unquoted `|`, `&`, `;`, `<`, `>`, `(`, `)`, `{`, `}`, and newline are
errors. imvr runs `sh` only when the paths hold a glob, a variable, `~`, or
command substitution. With `recursive` set in the config file, every
`open` loads directories recursively.

If the paths fail to expand, imvr logs the reason, such as
`illegal unquoted character '|'`, and adds nothing.

### exec

`exec <command>`

Runs the rest of the line with `sh -c`. The command gets the `$imvr_*`
variables in its environment and stdin from `/dev/null`. Its stdout and
stderr are imvr's. imvr does not wait for it to finish. If `sh` fails to
start, imvr logs `exec failed: <reason>`. See
[Environment variables](environment.md).

## Other

### bind

`bind <keys> <commands>`

Binds a key sequence to one or more commands, as a `[binds]` entry does,
without the `=`. The commands are the rest of the line, split on `;`.
A bind that conflicts with an existing bind logs
`key combination '<keys>' conflicts with an existing bind` and changes
nothing. Keys that fail to parse log
`invalid key combination '<keys>': <reason>`. See
[Keys and default binds](keys.md).

### quit

Exits imvr.

## Aliases

The built-in aliases are fixed in `BUILTIN_ALIASES` in `src/command.rs`:

| Alias | Command |
| --- | --- |
| `q` | `quit` |
| `n` | `next` |
| `p` | `prev` |
| `g` | `goto` |
| `z` | `zoom` |
| `o` | `open` |
| `bg` | `background` |
| `ss` | `slideshow` |
| `select_rel` | `next` |
| `select_abs` | `goto` |
| `scaling_method` | `scaling` |

User aliases come from the `[aliases]` section of the config file.
The parser resolves a name in this order:

1. a command name,
2. a built-in alias,
3. user aliases in file order.

An alias cannot replace a command or an earlier alias of the same name.
The arguments given to an alias are appended to its target with their raw
spacing. An alias can point at another alias. An alias chain that leads
back to itself is an error.

## Errors

imvr logs a command that fails to parse to stderr as
`imvr: <error>: <command>` and keeps running.

| Error | Cause |
| --- | --- |
| `empty command` | The text holds no command name, as in `close;;next`. |
| `unknown command: '<name>'` | No command or alias has this name. |
| `alias '<name>' refers to itself` | An alias chain loops. |
| `usage: <usage line>` | Wrong number or kind of arguments. Numbers must parse fully: `next 3abc` is an error. |
| `invalid <kind>: '<value>'` | An unknown scaling mode or upscaling method, or a bad color. |
| `unterminated quote in '<command>'` | A quote opens and never closes. |
