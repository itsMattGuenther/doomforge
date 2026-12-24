#!/usr/bin/env python3
"""Synthesizes the built-in riffs in assets/. Needs numpy; the app itself does not.

Everything is generated from scratch: plucked strings into a distortion stage,
plus synthetic drums. No samples, so there is nothing to license.
"""
import subprocess
import wave
from pathlib import Path

import numpy as np

RATE = 44100
OUT = Path(__file__).resolve().parent.parent / "assets"
rng = np.random.default_rng(666)

# One token per 16th note: semitones above drop D, then m = palm mute, o = open.
# Drums: K kick, S snare, H hat, C crash, one row per instrument.
TIERS = [
    ("0-doom", 80, ["0o . . . . . . . 0m . 0m . 1o . . .", "0o . . . . . . . 6o . . . 5o . . .",
                    "0o . . . . . . . 0m . 0m . 3o . . .", "1o . . . . . . . 0o . . . . . . ."],
     dict(K="x.......x.x.....", S="....x.......x...", H="x...x...x...x...", C=[0])),
    ("1-groove", 95, ["0m . 0m 0m . 0m 3o . 0m . 0m 0m 5o . 3o .", "0m . 0m 0m . 0m 3o . 6o . 5o . 3o . 1o ."],
     dict(K="x..x.x..x.xx....", S="....x.......x...", H="x.x.x.x.x.x.x.x.", C=[0])),
    ("2-gallop", 112, ["0m . 0m 0m 0m . 0m 0m 0m . 0m 0m 3o . 5o .", "0m . 0m 0m 0m . 0m 0m 6o . 5o . 3o . 1o ."],
     dict(K="x.xxx.xxx.xxx.xx", S="....x.......x...", H="x.x.x.x.x.x.x.x.", C=[0, 2])),
    ("3-thrash", 130, ["0m 0m 0m 0m 1o . 0m 0m 0m 0m 3o . 0m 0m 1o .", "0m 0m 0m 0m 6o . 0m 0m 5o . 3o . 1o . 0o ."],
     dict(K="xxxxxxxxxxxxxxxx", S="....x.......x...", H="x.x.x.x.x.x.x.x.", C=[0, 2])),
    ("4-inferno", 148, ["0o 0o 0o 0o 1o 1o 1o 1o 0o 0o 0o 0o 3o 3o 3o 3o", "6o 6o 6o 6o 5o 5o 5o 5o 3o 3o 3o 3o 1o 1o 1o 1o"],
     dict(K="xxxxxxxxxxxxxxxx", S="....x.......x...", H="x.x.x.x.x.x.x.x.", C=[0, 1, 2, 3])),
]


def pluck(freq, seconds, damping):
    """Karplus-Strong string, one period at a time."""
    period = int(RATE / freq)
    wavelet = rng.uniform(-1, 1, period)
    wavelet = (wavelet + np.roll(wavelet, 1)) / 2
    count = int(seconds * RATE / period) + 1
    rows = np.empty((count, period))
    for i in range(count):
        rows[i] = wavelet
        wavelet = damping * (0.5 * wavelet + 0.5 * np.roll(wavelet, 1))
    return rows.ravel()


def add(track, start, sound):
    """Mix in, wrapping past the end so the loop has no seam."""
    np.add.at(track, (int(start) + np.arange(len(sound))) % len(track), sound)


def band(signal, curve):
    """Filter with a frequency curve [(hz, gain), ...]. Circular, so loops stay seamless."""
    hz = np.fft.rfftfreq(len(signal), 1 / RATE)
    points, gains = zip(*curve)
    return np.fft.irfft(np.fft.rfft(signal) * np.interp(hz, points, gains), len(signal))


CAB = [(0, 0), (70, .2), (110, 1), (350, .75), (700, .6), (2200, 1.1), (3800, .8), (5200, .15), (8000, 0)]


def guitar(riff, step, size, detune):
    dry = np.zeros(size)
    for i, (note, length) in enumerate(riff):
        if note is None:
            continue
        semitone, muted = int(note[:-1]), note[-1] == "m"
        hold = step * length / RATE
        for interval in (0, 7, 12):         # root, fifth, octave
            freq = 73.42 * detune * 2 ** ((semitone + interval) / 12)
            sound = pluck(freq, min(hold, .16) if muted else hold, .90 if muted else .998)
            sound *= np.minimum(1, np.arange(len(sound))[::-1] / 300)
            add(dry, i * step + rng.uniform(0, .004) * RATE, sound)
    dry = band(dry, [(0, 0), (90, .4), (250, 1), (1500, 1.4), (6000, .6), (9000, 0)])
    return band(np.tanh(dry / dry.std() * 5), CAB)


def drums(pattern, bars, step, size):
    left = np.zeros(size)
    t = np.arange(int(.22 * RATE)) / RATE
    kick = np.sin(2 * np.pi * (48 * t + 5.5 * (1 - np.exp(-t * 38)))) * np.exp(-t * 17)
    kick[:120] += rng.uniform(-.7, .7, 120)
    snare = rng.normal(0, .45, len(t)) * np.exp(-t * 20) + np.sin(2 * np.pi * 190 * t) * np.exp(-t * 26)
    hat = np.diff(rng.normal(0, .3, len(t) + 1)) * np.exp(-t * 70)
    tc = np.arange(int(1.4 * RATE)) / RATE
    crash = np.diff(rng.normal(0, .3, len(tc) + 1)) * np.exp(-tc * 3)
    for bar in range(bars):
        for name, sound, volume in (("K", kick, 1.0), ("S", snare, .75), ("H", hat, .28)):
            for i, mark in enumerate(pattern[name]):
                if mark == "x":
                    add(left, (bar * 16 + i) * step, sound * volume * rng.uniform(.88, 1))
        if bar % 4 in pattern["C"]:
            add(left, bar * 16 * step, crash * .32)
    return left


def render(name, bpm, lines, pattern):
    bars = 8 if bpm > 110 else 4
    bar_frames = round(RATE * 240 / bpm)
    step, size = bar_frames / 16, bar_frames * bars
    tokens = " ".join(lines[i % len(lines)] for i in range(bars)).split()
    riff = []
    for i, token in enumerate(tokens):
        length = 1
        while i + length < len(tokens) and tokens[i + length] == ".":
            length += 1
        riff.append((None if token == "." else token, length))
    sides = [guitar(riff, step, size, d) for d in (.998, 1.003)]    # double tracked
    low = np.zeros(size)
    for i, (note, length) in enumerate(riff):
        if note:
            add(low, i * step, pluck(36.71 * 2 ** (int(note[:-1]) / 12), step * length / RATE, .995))
    low = np.tanh(band(low / low.std() * 1.5, [(0, 0), (35, 1), (180, 1), (700, .3), (1500, 0)]))
    kit = drums(pattern, bars, step, size)
    mix = np.stack([s / s.std() * .15 + low * .2 + kit * .6 for s in sides], axis=1)
    mix = np.tanh(mix * 1.25)
    mix *= .85 / np.abs(mix).max()
    path = OUT / f"{name}-{bpm}bpm.wav"
    with wave.open(str(path), "wb") as f:
        f.setnchannels(2)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes((mix * 32767).astype("<i2").tobytes())
    ogg = path.with_suffix(".ogg")
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", path, "-c:a", "libvorbis", "-q:a", "4", ogg], check=True)
    path.unlink()
    print(f"{ogg.name}  {size} frames  {size / RATE:.1f}s  rms {mix.std():.2f}")


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    for tier in TIERS:
        render(*tier)
