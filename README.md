# DOOMFORGE

Makes the AI models on your own computer run faster. Loudly.

![DOOMFORGE tuning a model](docs/tuning.png)

Local AI models usually run with safe default settings. Many can go a lot faster, if you know which switches to flip
for your exact machine. DOOMFORGE finds out by trying: it starts your model with different speed settings, times each
one, and keeps only what's clearly faster. Then it gives you a ready-made way to start the model at full speed.

You don't need to know the jargon. Everything on screen is explained in plain English next to it. And there's metal,
which gets heavier as the tuning goes on.

## What it found on one PC

Measured with an RTX 4090. Each winner beat the stock settings twice, from a fresh start.
Speeds are in words, at about 0.75 words per token.

| Model | Before | After | |
|---|---|---|---|
| Qwen3.8 27B (4-bit) | writes 38 words a second | **63** | 65% faster |
| Muse Glimmer 1.5 30B (4-bit), with its guesser file | writes 40 words a second | **93** | 133% faster |
| Nemotron Labs Cascade 3 30B (4-bit), too big for the card | reads 1,554 words a second | **3,804** | 145% faster, writing unchanged |

You read about 4 words a second. The rest helps when a model thinks before it answers or writes code. Not every model
gains this much, and when stock is fastest it tells you so. So far it has only been tested on this one PC, so results
from other machines are very welcome.

## Run it

You need Linux, [Rust](https://rustup.rs), [llama.cpp](https://github.com/ggml-org/llama.cpp) (the free program that
runs the models) and a model file that ends in `.gguf`. An NVIDIA card is best: other cards aren't recognized yet.
On Debian and Ubuntu, also install `libasound2-dev`.

```bash
git clone https://github.com/itsMattGuenther/doomforge
cd doomforge
./run.sh --llama /folder/with/llama-server --models /folder/with/models
```

It remembers the folders, so next time `./run.sh` is enough. Then:

1. **Pick a model.** It shows which ones fit your graphics card.
2. **Tune it.** Press Enter. It takes a few minutes and your card will get loud.
3. **Use it.** Press Enter to chat in your browser, or Y to copy the command that starts it.

![Before and after](docs/results.png)

`doomforge --list` prints your models. `doomforge --tune NAME` tunes one without the screens. `--help` has the rest.

## What it tries

- **Guessers** (speculative decoding), when the model has one built in or in a file next to it
- **Prompt batch size**, for faster reading
- **CPU threads and how tightly to pack the graphics card**, only when a model doesn't fit on the card

It only changes speed settings, never the ones that decide what the model says.

If another program keeps the graphics card busy, the times wouldn't be fair. DOOMFORGE names the program and times that
test again.

## Your own music

Put tracks in `music/`. The first character is the intensity: `0` is idle, `4` is the heaviest. WAV, MP3, OGG and
FLAC work. With the tempo in the name (`3-thrash-130bpm.mp3`) it switches at the end of the bar, otherwise it crossfades.
The built-in riffs are synthesized by `tools/render_metal.py`. Press M for silence.

## Privacy

No accounts, no telemetry. It only talks to the llama.cpp it starts, on your machine. Settings are in
`~/.config/doomforge`, results in `~/.local/share/doomforge`.

## Code

| File | Job |
|---|---|
| `src/forge.rs` | the tuner, and starting a tuned model |
| `src/gguf.rs` | finds models and reads their headers |
| `src/rig.rs` | what this machine has |
| `src/help.rs` | every plain-English explanation |
| `src/ui.rs` | the screens |
| `src/theme.rs` | the colors, borders and banner |
| `src/fx.rs` | the old-monitor effects |
| `src/audio.rs` | the soundtrack |

This is young and changing fast. [Help is welcome](CONTRIBUTING.md). [MIT license](LICENSE).
