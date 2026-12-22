"""Writes a finished song to a tagged audio file with ffmpeg, and reads it back."""

import base64
import json
import os
import struct
import subprocess
from pathlib import Path

import numpy as np

from catalogue import Entry
from covers import SIZE, cover
from synth import SAMPLE_RATE

FFMPEG = os.environ.get("FFMPEG", "ffmpeg")
FFPROBE = os.environ.get("FFPROBE", "ffprobe")
CD_RATE = ["-ar", "44100"]
CODECS = {
    "mp3": ["-c:a", "libmp3lame", "-q:a", "2", "-id3v2_version", "3", *CD_RATE],
    "mp3 320": ["-c:a", "libmp3lame", "-b:a", "320k", "-id3v2_version", "3", *CD_RATE],
    "opus": ["-c:a", "libopus", "-b:a", "128k"],
    "flac": ["-c:a", "flac", "-af", "aresample=44100:osf=s16:dither_method=triangular_hp"],
    "flac 24": ["-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24"],
    "aac": ["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart", *CD_RATE],
    "vorbis": ["-c:a", "libvorbis", "-q:a", "6", *CD_RATE],
}
FRONT_COVER = 3


def run(arguments: list[str], given: bytes = b"") -> bytes:
    done = subprocess.run(arguments, input=given, capture_output=True)
    if done.returncode:
        raise RuntimeError(f"{arguments[0]} failed: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


def ffmpeg(*arguments: str, given: bytes = b"") -> bytes:
    return run([FFMPEG, "-hide_banner", "-loglevel", "error", "-y", *arguments], given)


def tags(entry: Entry) -> dict[str, str]:
    album = entry.album
    found = {
        "title": entry.title,
        "artist": entry.artist,
        "album": album and album.name,
        "track": entry.track,
        "genre": entry.genre or (album and album.genre),
        "date": entry.year or (album and album.year),
    }
    return {name: str(value) for name, value in found.items() if value}


def cover_jpeg(entry: Entry) -> bytes | None:
    if entry.album is None or entry.album.cover is None:
        return None
    pixels = cover(entry.album.name, entry.album.cover).tobytes()
    size = f"{SIZE}x{SIZE}"
    return ffmpeg(
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        size,
        "-i",
        "-",
        "-q:v",
        "3",
        "-f",
        "mjpeg",
        "-",
        given=pixels,
    )


def picture_block(jpeg: bytes) -> str:
    """The cover as Ogg files carry it: a FLAC picture block in a comment."""
    kind = b"image/jpeg"
    header = struct.pack(">II", FRONT_COVER, len(kind)) + kind + struct.pack(">I", 0)
    header += struct.pack(">IIIII", SIZE, SIZE, 24, 0, len(jpeg))
    return base64.b64encode(header + jpeg).decode()


def metadata_file(fields: dict[str, str]) -> str:
    def escaped(text: str) -> str:
        return "".join(f"\\{letter}" if letter in "=;#\\\n" else letter for letter in text)

    return ";FFMETADATA1\n" + "".join(f"{name}={escaped(value)}\n" for name, value in fields.items())


def write(entry: Entry, sound: np.ndarray, folder: Path) -> Path:
    target = folder / entry.file_name
    work = folder / f".{entry.name}"
    work.mkdir(parents=True, exist_ok=True)
    try:
        fields, jpeg = tags(entry), cover_jpeg(entry)
        is_ogg = target.suffix in (".ogg", ".opus")
        if jpeg and is_ogg:
            fields["METADATA_BLOCK_PICTURE"] = picture_block(jpeg)
        (work / "tags").write_text(metadata_file(fields), encoding="utf-8")
        command = ["-f", "f32le", "-ar", str(SAMPLE_RATE), "-ac", "2", "-i", "-", "-i", str(work / "tags")]
        picture = []
        if jpeg and not is_ogg:
            (work / "cover.jpg").write_bytes(jpeg)
            command += ["-i", str(work / "cover.jpg")]
            picture = [
                "-map",
                "2:v",
                "-c:v",
                "copy",
                "-disposition:v",
                "attached_pic",
                "-metadata:s:v",
                "comment=Cover (front)",
            ]
        finished = work / f"song{target.suffix}"
        given = sound.T.astype("<f4").tobytes()
        ffmpeg(
            *command,
            "-map",
            "0:a",
            *picture,
            "-map_metadata",
            "1",
            *CODECS[entry.codec],
            str(finished),
            given=given,
        )
        finished.replace(target)
    finally:
        for leftover in work.iterdir():
            leftover.unlink()
        work.rmdir()
    return target


def read(path: Path) -> np.ndarray:
    raw = ffmpeg("-i", str(path), "-map", "0:a", "-f", "f32le", "-ar", str(SAMPLE_RATE), "-ac", "2", "-")
    return np.frombuffer(raw, "<f4").reshape(-1, 2).T.astype(np.float64)


def read_tags(path: Path) -> tuple[dict[str, str], bool]:
    """The tags as ffprobe sees them, and whether there is a cover."""
    found = json.loads(
        run([FFPROBE, "-v", "error", "-show_format", "-show_streams", "-of", "json", str(path)])
    )
    fields = dict(found["format"].get("tags", {}))
    for stream in found["streams"]:
        if stream["codec_type"] == "audio":
            fields |= stream.get("tags", {})
    has_cover = any(stream["codec_type"] == "video" for stream in found["streams"])
    return {name.lower(): value for name, value in fields.items()}, has_cover
