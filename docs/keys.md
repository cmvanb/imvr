# Keys and default binds

This page mirrors `src/keys.rs` and the key handling in `App::on_key` in
`src/app.rs`.

## Key names

imvr names each key press the way imv does, in `describe_key`:

1. The modifier prefixes, in this order: `Ctrl+`, `Meta+`, `Shift+`.
   `Meta` is the Alt key.
2. The xkb keysym name of the key, as the keymap produces it with the
   modifiers applied. Examples: `a`, `G`, `Left`, `Return`, `space`,
   `plus`, `bracketleft`.

Examples of full names:

| Keys pressed | Name |
| --- | --- |
| `q` | `q` |
| Shift and `g` | `Shift+G` |
| Shift and `=` on a US layout | `Shift+plus` |
| Ctrl and `r` | `Ctrl+r` |
| Alt and `f` | `Meta+f` |
| Ctrl, Alt, Shift, and `x` | `Ctrl+Meta+Shift+X` |

- Only Ctrl, Alt, and Shift are part of the name. Super and other
  modifiers are ignored.
- A modifier key pressed on its own has no name and matches nothing.
- A key typed with Shift carries the `Shift+` prefix. A bind for a
  capital letter must include it: `<Shift+G>`, not `G`.
- A tool such as `wev` prints the keysym names of key presses.

## Key syntax

Bind keys, in `[binds]` and in the `bind` command, are a sequence:

- Each plain character is one key: `gg` is `g` then `g`.
- `<name>` is one key with a longer name or modifiers: `<Left>`,
  `<Ctrl+a>`, `<Shift+G>`.
- Plain characters and `<name>` blocks mix: `<Ctrl+a>p`.
- A lone `>` is a key.

These forms are errors:

| Form | Error |
| --- | --- |
| empty | `no keys given` |
| `<` without `>` | `unclosed '<' in keys: '<keys>'` |
| `<>` | `empty '<>' in keys: '<keys>'` |
| `<Shift+` and a lowercase letter, as `<Shift+n>` | the legacy syntax. imvr warns and skips the bind. |

## Matching

- imvr matches key presses against the bind table one key at a time.
- A press that completes a bind runs its commands in order and starts a
  new sequence.
- A press that starts or continues a bind waits for the next key.
- A press that matches nothing discards the keys typed so far.
- A second `Escape` in a row discards the keys typed so far instead of
  being matched.
- A bind cannot be a prefix of another bind. Adding `g` while `gg` is
  bound, or `gx` while `g` is bound, is a conflict.
- Removing a bind with an empty command list leaves its keys in the
  table. After `gg` is removed, adding `g` is still a conflict. Only
  `suppress_default_binds` frees the keys of a default bind.
- A removed key still counts as the start of a sequence. After `x =`,
  pressing `x` makes imvr ignore the next key press.

## Keys outside the bind table

- `:` opens the command console. imvr checks for it before the bind table,
  so it works with `suppress_default_binds` and cannot be rebound.
- While the console is open, every key goes to the console.

### Console keys

| Key | Action |
| --- | --- |
| `Return` | Run the line and close the console. |
| `Escape` | Close the console without running the line. |
| `Left`, `Ctrl+b` | Move the cursor one character left. |
| `Right`, `Ctrl+f` | Move the cursor one character right. |
| `Ctrl+a` | Move the cursor to the start. |
| `Ctrl+e` | Move the cursor to the end. |
| `BackSpace` | Delete the character before the cursor. |
| `Up`, `Ctrl+p` | Show the previous line from history. |
| `Down`, `Ctrl+n` | Show the next line from history, or the line being typed after the newest. |

Other keys insert their text at the cursor. History keeps each submitted
line that is not empty and differs from the line before it. History lasts
until imvr exits.

## Pointer

| Input | Action |
| --- | --- |
| Drag with the left button | Pan the image. |
| Scroll | Zoom around the pointer. Each unit of the compositor's scroll value is one 4% step. |

Pinch gestures are not supported.

## Key repeat

A held key repeats at the delay and rate the compositor sends. Release and
loss of keyboard focus stop the repeat. A rate of 0 disables repeat. See
[The key repeat bug and its fix](../explanation/key-repeat.md).

## Default binds

The default binds are `DEFAULT_BINDS` in `src/keys.rs`, in the order imv
adds them. They match imv 5.0.1. `suppress_default_binds` removes all of
them.

The table below is generated from `DEFAULT_BINDS`. To regenerate it, run
this command in the repository root:

```sh
sed -n '/^pub const DEFAULT_BINDS/,/^];/p' src/keys.rs \
	| sed -n 's/^    ("\(.*\)", "\(.*\)"),$/| `\1` | `\2` |/p'
```

| Keys | Commands |
| --- | --- |
| `q` | `quit` |
| `<Left>` | `prev` |
| `<bracketleft>` | `prev` |
| `<Right>` | `next` |
| `<bracketright>` | `next` |
| `gg` | `goto 0` |
| `<Shift+G>` | `goto -1` |
| `j` | `pan 0 -50` |
| `k` | `pan 0 50` |
| `h` | `pan 50 0` |
| `l` | `pan -50 0` |
| `x` | `close` |
| `f` | `fullscreen` |
| `d` | `overlay` |
| `p` | `exec echo $imv_current_file` |
| `<Up>` | `zoom 1` |
| `<Shift+plus>` | `zoom 1` |
| `i` | `zoom 1` |
| `<Down>` | `zoom -1` |
| `<minus>` | `zoom -1` |
| `o` | `zoom -1` |
| `c` | `center` |
| `s` | `scaling next` |
| `<Shift+S>` | `upscaling next` |
| `a` | `zoom actual` |
| `r` | `reset` |
| `<period>` | `next_frame` |
| `<space>` | `toggle_playing` |
| `t` | `slideshow +1` |
| `<Shift+T>` | `slideshow -1` |

> [!NOTE]
> imv's man page lists `Ctrl+r` as rotate by 90 degrees. Neither imv's
> code nor imvr binds it by default. imv's shipped `/etc/imv_config` binds
> it.
