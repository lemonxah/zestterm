# Zest image protocol, version 1

Shows pictures in the terminal. It covers what the kitty protocol leaves out: common image files without converting them first, sizes and layers in plain words, and pixels brighter than SDR white.

## Shape

```
ESC _ Z key=value,key=value ; base64 data ESC \
```

The data is optional. Split long data by sending `more=1` on every command except the last. The first command carries the other keys, and the rest need only `more`.

## Operations

| `op` | Does |
| --- | --- |
| `show` | Loads a picture and draws it at the cursor |
| `store` | Loads a picture under `id` without drawing it |
| `place` | Draws the stored picture `id` at the cursor |
| `delete` | Removes the picture `id`, or only its placement `place`. Without `id`, removes everything |
| `query` | Reports the version, cell size in pixels, formats, animated formats and colours |

## Loading

| Key | Values | Default |
| --- | --- | --- |
| `id` | Number from 1. Loading the same `id` again replaces the picture | none |
| `format` | `auto` (PNG, JPEG, GIF, WebP, BMP), `rgb8`, `rgba8`, `rgba16`, `rgba16f` | `auto` |
| `width`, `height` | Pixels. Needed for every format except `auto` | |
| `color` | `srgb`, `linear` (BT.709, 1.0 is SDR white), `pq` (BT.2100 PQ, 203 nits is SDR white). Applies to `rgba16` and `rgba16f` | `srgb` |
| `compress` | `zlib` | none |
| `animate` | `yes`, `no`. With `no` only the first picture of an animated PNG, GIF or WebP file is loaded | `yes` |
| `from` | `data`, `file`, `temp`, `shm`. All but `data` send a path or name as the data | `data` |

16-bit samples are little endian, in the order red, green, blue, alpha. Alpha is not premultiplied.

A `temp` file is deleted after reading only if it is in a temporary folder and its path contains `tty-graphics-protocol`.

Animated files play as often as the file says, and only while they are visible. An animation that needs more than 320 MB unpacked shows its first picture only, and so does an animated PNG with 16 bits per channel.

## Drawing

| Key | Values | Default |
| --- | --- | --- |
| `place` | Number from 1. Using it again moves that placement | none |
| `cols`, `rows` | Size in cells. With one, the other follows from the shape. With neither, the picture's own size, reduced to fit the width | |
| `fit` | `contain`, `cover`, `fill` | `contain` |
| `crop` | `x+y+width+height` in pixels | whole picture |
| `layer` | `above` text, `below` text, `background` (below coloured cells) | `above` |
| `cursor` | `after` (last row, right of the picture), `stay` | `after` |

## Replies

Commands with an `id`, and every `query`, get a reply:

```
ESC _ Z id=5,status=ok ESC \
ESC _ Z id=5,status=error ; message ESC \
```

`quiet=ok` hides successes and `quiet=all` hides every reply.

To check for support, send a `query` followed by `ESC [ c`. If the answer to `ESC [ c` comes first, the protocol is not supported.

## Example

```sh
printf '\033_Zop=show,from=file,cols=40;%s\033\\' "$(printf %s "$PWD/photo.jpg" | base64 -w0)"
```
