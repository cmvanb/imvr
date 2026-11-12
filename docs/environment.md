# Environment variables

## Variables imvr exports

imvr sets these variables for every `exec` command and for every `open`
argument and template it expands through `sh`. Templates that expand
without `sh` read the same values. `Snapshot::vars` in `src/expand.rs`
formats them.

| Variable | Value | Example |
| --- | --- | --- |
| `imv_pid` | Process id of the viewer. | `4242` |
| `imv_current_file` | Path of the current image, `-` for stdin data, or empty when the list is empty. | `/pics/cat.png` |
| `imv_scaling_mode` | Label of the scaling mode: `actual size`, `shrink to fit`, `scale to fit`, or `crop`. | `scale to fit` |
| `imv_loading` | `1` while an image is loading, else `0`. | `0` |
| `imv_current_index` | 1-based index of the current image, or `0` when the list is empty. | `3` |
| `imv_file_count` | Number of images in the list. | `5` |
| `imv_width` | Width of the shown image in pixels, or `0` when none is shown. | `640` |
| `imv_height` | Height of the shown image in pixels, or `0` when none is shown. | `480` |
| `imv_scale` | Current scale in percent, truncated to an integer. | `123` |
| `imv_slideshow_duration` | Seconds per image, with six decimals. `0.000000` when the slideshow is off. | `3.000000` |
| `imv_slideshow_elapsed` | Seconds the current image has been shown in the slideshow, with six decimals. | `0.500000` |

The names keep imv's `imv_` prefix, so scripts written for imv work
unchanged.

## Variables imvr reads

| Variable | Use |
| --- | --- |
| `WAYLAND_DISPLAY` | The Wayland socket to connect to. |
| `XDG_RUNTIME_DIR` | Directory of the IPC socket. Without it, imvr uses `/tmp`. |
| `imv_config` | Path of the config file. Checked first. |
| `XDG_CONFIG_HOME` | Config file lookup: `$XDG_CONFIG_HOME/imv/config`. |
| `HOME` | Config file lookup: `$HOME/.config/imv/config`, `$HOME/.imv_config`, and `$HOME/.imv/config`. |

Templates and `open` arguments can also read any other variable of the
process environment, such as `$HOME`.

See also [Config file](config.md#where-imvr-looks-for-the-config-file) and
[IPC protocol and imvr-msg](ipc.md).
