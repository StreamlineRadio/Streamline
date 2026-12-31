# ADR 0007: Ultravox 2.1 against a Shoutcast 2 server (SPK-04)

- Status: accepted. Only measured with one version of the server, the DNAS 2.6.0.753 (see Not measured)
- Date: 2026-12-29
- Issues: #130 (SPK-04), #252 (STR-04) and #1034 (STR-09)
- Code: `crates/stream/src/ultravox.rs`, and its tests in `crates/stream/tests/shoutcast`
- Feeds: #344 (the Encoders dialog) and #345 (song titles)

## Context

A Shoutcast 2 server is called DNAS. It takes a source in two ways: the protocol of Shoutcast 1 (#251), and Ultravox 2.1, its own. There is little documentation of Ultravox 2.1. This is what I found, and which way Streamline uses.

## Where the facts come from

- **D1**: "SHOUTcast 2 (Ultravox 2.1) Protocol Details", from the Winamp wiki. The wiki is offline. I could only read parts of the page that others quote.
- **D2**: [ISMA TD00105 part 2](https://www.oipf.tv/docs/mpegif/td00105-part2.pdf), the document of Ultravox 3. It has the same frames and metadata as 2.1, and another handshake.
- **D3**: [GoCast](https://github.com/HardCastleX/GoCast), an open source client (GPL-3.0). I read it for the order of the requests and copied nothing.
- **M**: measured against the DNAS 2.6.0.753 of `pnpm test-servers:up`.

## Decision

- Streamline can do both. The user picks the protocol of an encoder in its settings (#344).
- For a DNAS 2 we recommend Ultravox. For a Shoutcast 1 server, the Shoutcast 1 protocol is the only one.
- Nothing is chosen automatically. I have no Shoutcast 1 server to see what it does with an Ultravox request, and the two protocols go to different ports.

Why Ultravox for a DNAS 2:

|                                                | Shoutcast 1 protocol                                     | Ultravox                                         |
| ---------------------------------------------- | -------------------------------------------------------- | ------------------------------------------------ |
| The bitrate is too high                        | The server hangs up without a reason, so we try again    | `NAK:Bit Rate Error`, so we stop and can say why |
| The stream isn't in the settings of the server | The same                                                 | `NAK:2.1:Stream ID Error`, so we stop            |
| When we know that we're live                   | After waiting for 1 second                               | At once, the server says so                      |
| Titles                                         | A separate web request, with the password in its address | Between the audio, over the same connection      |
| A title that the server skips                  | Listeners keep the title of the last song                | Listeners see no title                           |
| Ports to open                                  | 2                                                        | 1                                                |

The DNAS skips the same titles over both, and Ultravox isn't safer on the network.

## The protocol

Ultravox goes to `portbase`, the port for listeners. The port after it is only for Shoutcast 1 sources. The DNAS hangs up on Ultravox there (M).

### Frames

| Bytes | What                                                       |
| ----- | ---------------------------------------------------------- |
| 1     | `0x5A` (D2)                                                |
| 1     | Reserved, 0 (D2)                                           |
| 2     | The message: 4 bits for the class and 12 for the type (D2) |
| 2     | The length of the payload (D2)                             |
| n     | The payload, at most 16377 bytes (M)                       |
| 1     | `0x00` (D2)                                                |

Numbers have the high byte first (D2). The DNAS hangs up on a payload of 16378 bytes, without a reason (M). A wrong first or last byte, an empty payload and an unknown message get no answer, and the connection stays (M).

### Handshake

The client asks, and the server answers with a frame of the same message. The text is `ACK`, sometimes with a value behind it, or `NAK` with a reason (D1). A text ends with a zero byte. The DNAS sends that and takes a text without it too (M).

| Message                      | We send                                                           | The DNAS answers (M)                                  |
| ---------------------------- | ----------------------------------------------------------------- | ----------------------------------------------------- |
| `0x1009`                     | `2.1`                                                             | `ACK:foobar`, the key for the password                |
| `0x1001`                     | `2.1:<stream>:<user>:<password>`                                  | `ACK:2.1:Allow`                                       |
| `0x1040`                     | `audio/mpeg` or `audio/aacp`                                      | `ACK`                                                 |
| `0x1002`                     | `128000:128000`, the average and the maximum bitrate              | `ACK`                                                 |
| `0x1008`                     | `16377:1024`, the payload that we want and the least that we take | `ACK:16377`                                           |
| `0x1100`, `0x1101`, `0x1102` | The name, the genre and the URL, when there are any               | `ACK`                                                 |
| `0x1103`                     | `0` or `1`, for the public directory                              | `ACK`                                                 |
| `0x1004`                     | Nothing                                                           | `ACK:Data transfer mode`, and now the audio can start |

- The order is from D3. The DNAS takes other orders too (M).
- The client has to wait for each answer. When I sent 3 requests at once, the DNAS hung up (M). So a connect takes 7 to 10 round trips.
- The bitrate is in bits per second. The document doesn't say it for 2.1. On a stream with a limit of 64 kbps, `128:128` is accepted and `128000:128000` is refused (M).
- The DNAS answers `ACK:16377`, also when we ask for 1024 (M). So the client takes the smaller one of the two.
- D3 also asks for a buffer size, with `0x1003`. The DNAS doesn't need it (M), so we leave it out.
- The DNAS hangs up when it hears nothing for 6 seconds, during the handshake and after it (M). For the first request it waits 30 seconds.

### The password

It is encrypted with XTEA (D1): 32 cycles, blocks of 8 bytes that are filled up with zeros, each block by itself, with the high byte first, and written as hexadecimal digits (D3, M). The key is filled up with zeros or cut to 16 bytes (M). `crates/stream/src/xtea.rs` is our own code, with the published test vectors.

- The DNAS decrypts long passwords and passwords with an emoji the right way (M).
- In `dj:password` it takes what is after the colon as the password, also in the Shoutcast 1 protocol (M).
- A space behind the password is wrong here, and doesn't matter in the Shoutcast 1 protocol (M).
- It ignores the user (M). We leave it empty.

### Audio

`0x7000` is MP3 (D2) and `0x8003` is AAC (M: listeners that use Ultravox get AAC under that number, whatever number the source used). The payload is a piece of the encoded stream. A piece can end in the middle of an MP3 or AAC frame (M).

| Format              | What listeners get (M)                      |
| ------------------- | ------------------------------------------- |
| MP3                 | Sound                                       |
| AAC                 | Sound for 6 seconds, then the DNAS hangs up |
| Opus and Ogg Vorbis | Nothing. The DNAS accepts the source        |

The log of the DNAS says about AAC: "Format is not MP3, where only MP3 is allowed". That is the free version, without a paid licence. The source isn't told why. It is the same in the Shoutcast 1 protocol. #999 says that AAC works, but its test listens in those first 6 seconds.

### Titles

A title is XML in message `0x3902` (D1). The payload starts with 3 numbers of 2 bytes: the number of the title, how many packets it has, and which packet this is, from 1 (D2). The DNAS takes at most 32 packets (M). `TIT2` is the title and `TPE1` the artist (M):

```xml
<?xml version="1.0" encoding="UTF-8"?><metadata><TIT2>Title</TIT2><TPE1>Artist</TPE1></metadata>
```

- The server never answers to a title, right or wrong (M).
- It puts the title in the stream at the place where it came in (M). So a listener gets it together with the sound of that moment.
- It shows `Artist - Title`, or the one that is there (M).
- It ignores XML that isn't right: a missing end tag, a zero at the end, a control character, U+FFFE or U+FFFF, bytes that aren't UTF-8 (M). So we take those characters out, and write `&`, `<` and `>` as XML does.
- A title that is too long ends up in the audio of ordinary listeners. With 4000 bytes all was well, and with 4100 bytes I found the text of the title in the MP3 (M). We cut the title and the artist to 256 characters each, which is at most 2 KB.
- A listener that connects later gets the title that is there (M).

#### Titles that the server skips

The DNAS skips the same titles as in the Shoutcast 1 protocol, and says nothing to the source. It looks at the whole line, so "Track 1" is skipped and "Band - Track 1" is fine. Ordinary players then show no title. A player that uses Ultravox gets the XML anyway.

There is no list of them. I sent about 13,000 titles over both protocols and compared the log of the server with our rule, and searched for more words with a dictionary over the Shoutcast 1 protocol (all M). So there can be placeholders that I didn't find. Capitals don't matter.

| Skipped                                 | Examples                                                                                                      |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| Exactly this title                      | "Unknown", "Test", "Demo", "Preview", "Auto DJ", "Line Input", "-"                                            |
| Starts with this and has more behind it | "Artist - ", "New Artist ", "No Artist ", "Track ", "Stream ", "Line-In ", "- "                               |
| Starts with this                        | "Track0", "Track1" (so also "Track12"), and all ASCII marks but `# & - < = > @ \ ] \|`                        |
| Has this anywhere in it                 | "Radio Online", "Invalid Resource", "%] " as in "[50%] Song", `<html`, `<body`, `<div`, `<script`, `!doctype` |

Fine are "Unknown Artist", "Artist -", "Track2", "Tracks", numbers, one letter, and every title that starts with a character outside ASCII. The server takes a normal space in front away before it looks. Over Ultravox it takes U+FEFF out too, so we do that first. I tried 65,000 other characters in front of a title there, and it takes out none of them (M).

With a no-break space (U+00A0) in front the DNAS takes them, and shows and sends that space too (M). So we put one in front of the titles in the first three rows, and in no others. For the last row that isn't enough. In the first three of those it takes the place of the space in the middle. Over Ultravox the server puts the " - " between the artist and the title itself, so an artist that ends in "%]" gets one behind it. A title with HTML in it stays as it is and is skipped: that is a web page that ended up in the title, and no listener needs to see it.

Why this space: a zero width space (U+200B) and others get through as well (M). But Latin-1 has the no-break space and not the others, more fonts have it, and many programs that trim a title take it away. VLC and GStreamer read it as what it is, and Chrome draws a space for it (M). A player that reads UTF-8 as Latin-1 shows "Â" in front, as it already does for every "é".

### Refusals

| The DNAS (M)                                                              | Error                  | Tried again |
| ------------------------------------------------------------------------- | ---------------------- | ----------- |
| `NAK:2.1:Deny`                                                            | `Auth`                 | no          |
| `NAK:2.1:Stream ID Error`, for stream 0 or one that isn't in its settings | `MountNotFound`        | no          |
| `NAK:Bit Rate Error`                                                      | `BitrateRefused` (new) | no          |
| `NAK:Stream In Use`, after the password or at the end of the handshake    | `MountInUse`           | yes         |
| `NAK:2.1:Version Error`, `Parse Error`, `Payload Size Error` and the rest | `Protocol`             | yes         |
| It hangs up, or gives no answer in 13 seconds                             | `Network`              | yes         |

The text of the server never goes into the error or the log. A server could send the password back in it.

### The end

The client only hangs up. There is a message to end the stream, `0x1005` (D2), but I saw no difference: with and without it the listeners stayed connected for more than 25 seconds, and the next source could connect at once (M). A source that the server kicks gets no message either (M).

The DNAS keeps the last sound and titles of a stream when its source is gone. The next listener gets those first (M).

## What somebody on the network can learn

Shoutcast has no protection here, and Ultravox doesn't change that. Our client has no TLS for Shoutcast.

- The password. The server sends the key in readable text just before the password. It is `foobar`, unless the owner of the server changed it. Anybody who can read the network can turn the password back. It goes over the network once per connect.
- The sound, the titles and the details of the station. They aren't encrypted at all.
- The client can't check that it talks to the right server. Somebody who can change the traffic can pretend to be the server and get the password.

So the password of a Shoutcast server has to be one that isn't used for anything else. The DNAS also writes a wrong password in its log, in readable text (M).

In Streamline the password is a `SecretString`. The buffers that we make from it, encrypted or not, are wiped after use. A test checks that neither form gets into our logs.

## Not measured

- Other versions of the DNAS, and other software that takes Ultravox.
- A Shoutcast 1 server.
- A DNAS with a paid licence, so AAC for more than 6 seconds.
- AAC from an encoder of ours. We have none yet, the test sends frames of silence. By hand I used AAC-LC that I had made with another program.
- TLS on the side of the DNAS.
