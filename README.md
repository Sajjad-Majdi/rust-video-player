# Rust Video Player

A small, fast video and music player for Windows 10 and 11, written in Rust. It draws its own window with Direct2D (no web view)
and plays with [libmpv](https://mpv.io).

![Playing with the playlist open](Source%20Code/screenshots/playlist.png)

- Plays mp4, mkv, webm, avi, mov and more: H.264, HEVC, VP9 and AV1, with hardware decoding.
- Music too: mp3, m4a, flac, ogg, opus, wav, wma and more, on its own page with the cover, the real sound of the song and
  its lyrics (`.lrc`). One button switches between repeat all, repeat one and shuffle. The media keys of Windows work.
- The film owns the window. The controls float over it and go away while you watch.
- Continue watching: the start screen lists your last films, and each one opens where you left it.
- Subtitle look: size, colour, background, opacity and distance from the edge.
- Switch between the sound tracks of a film, or play the sound from another file.
- Picture size: fit, fill, stretch or original size, or pull a small film at its edges to zoom or change only the width or
  the height.
- Playlist: the other videos of the folder. Drag to reorder, sort by name, auto play next.
- Two subtitles at once, one at the bottom and one at the top, each with its own delay. Persian and other
  right-to-left text is drawn correctly, also from old cp1256 files.
- "Fix timing automatically" moves a subtitle that does not match the sound (other frame rate, cut or added scenes).
- Seven themes, a shortcut for everything, and no work at all while the film is paused.
- No account, no ads, no tracking. The player uses the network only for updates and to find subtitles.

| | |
|---|---|
| ![Start screen](Source%20Code/screenshots/start.png) | ![Audio and subtitles](Source%20Code/screenshots/subtitles.png) |

## Download

New here? Install the [full setup of 1.0.0](../../releases/download/v1.0.0/RustVideoPlayer-1.0.0-setup.exe). It brings the
video engine, and the player then offers the small update to the newest version. A new full setup comes out only when the
engine changes. All files are on the [Releases](../../releases) page:

| File | What it is |
|---|---|
| `RustVideoPlayer-<version>-setup.exe` | The installer, with the video engine (about 35 MB) |
| `RustVideoPlayer-<version>-update.exe` | Only for an installed copy: the player without the engine (under 1 MB). The built-in update uses it |

The files are not code-signed, so Windows SmartScreen may warn on the first start ("More info" > "Run anyway").

## Install and uninstall

- **Install:** run the setup. It installs for the current user only, in `%LOCALAPPDATA%\Programs\Rust Video Player`, and
  needs no administrator rights. It adds a Start menu shortcut and an entry in "Open with". Your default player is not
  changed.
- **Uninstall:** Settings > Apps > Installed apps > Rust Video Player. Your settings and resume points in
  `%APPDATA%\Rust Video Player` are kept; delete that folder to remove them too.
- **Updates:** when a new version is out, a small round button shows beside the pin. Nothing is installed until you
  press it. The film comes back at the same second.

## Keys

| Key | Action |
|---|---|
| Space or K | Play / pause |
| Left, Right | 5 seconds back / forward |
| Up, Down or the wheel | Volume (up to 150 %) |
| Enter, F11 or double click | Full screen |
| N, P | Next / previous file |
| `[`, `]` | Slower / faster |
| M | Mute |
| T | Always on top |
| Ctrl+O | Open |

The full list is in Settings > Shortcuts.

## Subtitles from the internet

"Find online" in the subtitle menu searches [SubDL](https://subdl.com) and [subf2m](https://subf2m.co) for the film or
episode that is open. The best match for your file comes first, and a subtitle that was made for another release is
timed to the sound by itself. The file is saved next to the film.

The search goes through a small Cloudflare Worker ([Source Code/worker](Source%20Code/worker)), which holds the SubDL
key. It gets the title, year, season and episode read from the file name and the languages you chose. It keeps no
logs, only a count per address (hashed, for one day) so that nobody uses up the shared limit. With "Offer subtitles
found online" on in the settings, it also searches when you open a film without a subtitle in your language.

## Build from source

Rust (stable, `x86_64-pc-windows-gnu`) on Windows:

```powershell
cd "Source Code/rvp"
cargo test
cargo build --release
```

To run it, put `libmpv-2.dll` next to `RustVideoPlayer.exe`. The build used in the releases is named in
[LIBMPV-SOURCE.txt](Source%20Code/vendor/LIBMPV-SOURCE.txt).

For the installers, put the same dll into `Source Code/vendor` and run
`powershell -File "Source Code/tools/release.ps1" -Build 2026010101` (needs [NSIS](https://nsis.sourceforge.io)).

`Source Code/tools/desktest.py` drives the player through a named pipe on an invisible desktop, and
`Source Code/tools/opentime.py` compares the opening time of several builds.

## Licence

The source code is under the [MIT licence](LICENSE). The setup also contains `libmpv-2.dll`, which is under the GPL, so
the installed package as a whole follows the GPL. The licence text and the place of its source are in the install folder
and in [Source Code/vendor](Source%20Code/vendor). The bundled Vazirmatn font is under the SIL Open Font License.
