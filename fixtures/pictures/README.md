# Picture fixtures

Pictures for the cover art tests, from flat colours. The tests make most pictures themselves, and these are the kinds that they can't.

| file              | what it is                                                                                  |
| ----------------- | ------------------------------------------------------------------------------------------- |
| `cmyk.jpg`        | a JPEG with the four colours of print, red left and blue right                              |
| `progressive.jpg` | a progressive JPEG, red left and blue right                                                 |
| `large.jpg`       | both of those in 1,000 x 1,000 pixels, the JPEG that takes the most memory for each of them |
| `interlaced.png`  | an interlaced PNG of 1,000 x 1,000 pixels and 16 bits per channel, red left and blue right  |
| `palette.png`     | a PNG of 300 x 300 pixels with a colour table, red left and see-through right               |
| `animated.png`    | an animated PNG with a red frame and a blue one                                             |

To rebuild them, run `./generate.sh`. It needs ImageMagick 7 and ffmpeg.
