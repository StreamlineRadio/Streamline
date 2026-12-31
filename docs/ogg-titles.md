# Titles in Opus and Ogg Vorbis streams

An MP3 stream gets its titles through the admin interface of Icecast. Icecast refuses that for Ogg. There the title is in the stream itself, in the header pages, and it can't change on the way. So a new title ends the logical stream and starts the next one, with new header pages. That is a chained stream (RFC 3533).

## What a listener gets

- At a new title the audio plays on. No sample is lost or played twice. The new title comes with the first audio after the change.
- Titles change at most once every 3 seconds, as for MP3. Of the titles that come sooner, only the last one goes out.
- Whoever joins gets the header pages first. Icecast keeps those of the current stream, and it sends the right ones to somebody who joins right at a title change.
- When the connection to the server drops, Icecast hangs up on the listeners. When Streamline is back it starts a new logical stream, with header pages, a new serial number and the newest 2 seconds of audio from the outage. A title that changed during the outage is in there at its own place.
- Icecast shows the title and the artist on its status page.

## Players

Not every player goes on at the next stream of a chain. I tried these on 2026-12-27 on Linux, with Icecast 2.5.0 and a new title every 10 seconds, for 40 seconds:

| Player           | Opus             | Vorbis                              | Shows the new title     |
| ---------------- | ---------------- | ----------------------------------- | ----------------------- |
| FFmpeg 8.0.1     | plays on, no gap | plays on, 3 ms extra at each change | not checked             |
| GStreamer 1.28.2 | plays on, no gap | plays on, a few ms off at times     | yes                     |
| VLC 3.0.23       | plays on         | plays on                            | yes                     |
| Chrome 157       | plays on         | plays on                            | a web page can't see it |
| Firefox 162.0.2  | plays on         | plays on                            | a web page can't see it |

VLC closes its audio output at each title and opens it again, so there can be a short gap. I didn't measure that. For the browsers I checked that the time of an `<audio>` element runs on, not the sound.

These are known to stop, or did in older versions. I didn't try them:

- Clementine and Windows Media Player stop at a change of title, a user reported. mpv plays on. ([Icecast mailing list, July 2021](https://lists.xiph.org/pipermail/icecast/2021-July/015535.html))
- Firefox 127.0.1 stopped at the first new title of an Opus stream. The bug is still open, but I don't see it in 162.0.2. ([Mozilla bug 1427527](https://bugzilla.mozilla.org/show_bug.cgi?id=1427527))
- ExoPlayer 2.17.0, which many Android apps use, failed on the second header of an Opus stream. ([google/ExoPlayer#10038](https://github.com/google/ExoPlayer/issues/10038)) Its successor Media3 only gave the first title in version 1.4.1. ([androidx/media#1756](https://github.com/androidx/media/issues/1756))

Safari plays Ogg since version 18.4. I found nothing about chained streams there.

MP3 has none of this. For listeners with an unknown player, an MP3 stream next to the Ogg one is the safe choice.
