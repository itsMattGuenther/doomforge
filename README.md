# DOOMFORGE

Finds out how fast your own computer can really run its AI models, and proves it. Loudly.

![DOOMFORGE tuning a model](docs/tuning.png)

AI models that run on your own PC have dozens of speed settings, and the best ones depend on your exact machine and
model. DOOMFORGE tries them for you: it starts your model with different settings, times each one, and keeps a setting
only if it beats the defaults twice. Then it gives you a ready-made way to use the model at that speed, here or in the
apps you already have.

You don't need to know the jargon. Everything on screen is explained in plain English next to it. And there's metal,
which gets heavier as the tuning goes on.

## What it found on one PC

Measured with an RTX 4090. "Before" is plain llama.cpp with its default speed settings and room for
16,384 tokens. The numbers are from the last race, after both got a fresh start. Speeds are in words, at about 0.75 words
per token.

| Model | Before | After | |
|---|---|---|---|
| Qwen3.8 27B (4-bit) | writes 38 words a second | **63** | 64% faster |
| Muse Glimmer 1.5 30B (4-bit), with its guesser file | writes 40 words a second | **92** | 130% faster |
| Nemotron Labs Cascade 3 30B (4-bit), too big for the card | reads 1,561 words a second | **3,796** | 143% faster, same writing speed |

These were measured with version 0.1.

The first two gains come from switching on a guesser, a small helper that llama.cpp leaves off for files you load
yourself. **If your model has no guesser and already fits on your card, expect little.** Faster reading only shows on
long messages: for the third model it saves about a second on 2,600 words. When stock is fastest, DOOMFORGE tells you so.

## Get it

You need Linux and at least one AI model.

**Ready-made:** pick a file on the [releases page](https://github.com/itsMattGuenther/doomforge/releases): `x64` for most
PCs, `arm64` for machines like the DGX Spark. The `silent` ones have no music and need nothing from your system.

```bash
chmod +x doomforge-linux-x64
./doomforge-linux-x64
```

**Or build it** with [Rust](https://rustup.rs). On Debian and Ubuntu, install `libasound2-dev` first.

```bash
git clone https://github.com/itsMattGuenther/doomforge
cd doomforge
./run.sh
```

**The engine:** DOOMFORGE uses [llama.cpp](https://github.com/ggml-org/llama.cpp), the free program that runs the models.
If you don't have it but you do have LM Studio or Ollama, it uses the one inside those.

**Your models:** it looks in the folders of LM Studio, Ollama, the Hugging Face cache, llama.cpp, and `~/models`.
Page 4 shows where it looked and what it found. For another place, start it once with `--models FOLDER`.

## Use it

1. **Pick a model.** It shows which ones fit your graphics card, and tells you when a guesser file exists that you don't
   have yet.
2. **Tune it.** Press Enter. A few minutes on a fast card, much longer without one. It shows the time left.
3. **Use it.** Press Enter to chat in your browser, Y to copy the command that starts it, or A to see how to use it in
   your other apps.

![Before and after](docs/results.png)

**In your other apps:** press K on page 3 and your tuned models stay available at `http://127.0.0.1:8666`, also after
DOOMFORGE closes and after a restart. Apps that take an OpenAI-style address can use them, and so can pi. A model loads
when an app asks for it and leaves the graphics card after five quiet minutes. It's off until you turn it on, only
this computer can reach it, and K turns it off again. For Ollama and LM Studio, DOOMFORGE writes down the settings
they understand.

**On another machine**, like a server or a DGX Spark: run DOOMFORGE on that machine, over SSH. It has to be where the
graphics chip is, because it times the real thing. It notices SSH, keeps quiet, and tells you how to open the chat on
your own computer.

**What's slowing down the model you're running now?** `doomforge --check` looks at the models that LM Studio, Ollama and
llama.cpp have loaded, and says what it sees: layers that aren't on the card, a guesser that's off, little room to
remember things.

## Without the screens

```
doomforge --list             the models it finds
doomforge --check            what slows down the models in your other apps
doomforge --tune NAME        tune one
doomforge --results          everything it measured
```

Add `--json` for scripts. For AI tools there's a skill, a short guide that teaches them to use DOOMFORGE properly:
[skills/doomforge](skills/doomforge/SKILL.md), or `doomforge --skill`.

## What it tries

It asks your llama.cpp which options it knows, and skips the rest.

- **Guessers** (speculative decoding), built into the model or in a file next to it
- **Reusing your own text**, for when you ask for a small change to something you pasted
- **Prompt batch size**, for faster reading
- **Only for models that don't fit on the card:** keeping the busiest experts on it, CPU threads, and how tightly to pack it

How it keeps itself honest:

- The winner races the defaults again, with a fresh start and new questions. Only those numbers count as the result.
- Then both take a quiz of 60 lookups with known answers. A winner that gets clearly more wrong is out.
- If another program keeps the graphics card busy, it names the program and times that test again. A disturbed test
  never wins.
- If tests couldn't run, it says the result isn't settled.

## What it can't tell you

- It has only been timed on one PC so far. AMD, Intel and shared-memory machines like the DGX Spark are supported in
  the code, but nobody has timed one yet. Results are very welcome.
- The timing test writes stories and code after about 3,000 tokens of notes. Your own use will differ.
- With a guesser, speed jumps around from answer to answer, so it can't separate settings that are close.
- The quiz catches a broken setting, not a slightly worse one. The exact wording of answers can change a little, because
  numbers get rounded differently.
- Whether a model fits is an estimate from its file size until you tune it.
- Settings it writes down for Ollama and LM Studio were timed in llama.cpp, not in those apps.
- It tries the settings that usually matter, not all of them. Other tuners, such as llama-optimize, search wider.

## Your own music

Put tracks in `music/` next to `run.sh`, or in `~/.local/share/doomforge/music`. The first character is the intensity:
`0` is idle, `4` is the heaviest. WAV, MP3, OGG and FLAC work. With the tempo in the name (`3-thrash-130bpm.mp3`) it
switches at the end of the bar, otherwise it crossfades. The built-in riffs are synthesized by `tools/render_metal.py`.
Press M for silence.

## Privacy

No accounts, no telemetry. It only talks to the llama.cpp it starts, on your machine. Settings are in
`~/.config/doomforge`, results in `~/.local/share/doomforge`.

## Code

| File | Job |
|---|---|
| `src/forge.rs` | the tuner, and starting a tuned model |
| `src/exam.rs` | what the model is asked while it's timed, and the quiz |
| `src/engine.rs` | finds llama.cpp and asks what it can do |
| `src/gguf.rs` | finds models and reads their headers |
| `src/rig.rs` | what this machine has |
| `src/check.rs` | looks at models in other apps |
| `src/apps.rs` | tuned models for other apps |
| `src/plain.rs` | everything that works without the screens |
| `src/help.rs` | every plain-English explanation |
| `src/ui.rs`, `src/theme.rs`, `src/fx.rs` | the screens, their colors, and the old-monitor effects |
| `src/audio.rs` | the soundtrack |

`cargo test` runs whole tuning runs with a stand-in for llama.cpp, so you don't need a model or a graphics card to
work on it. This is young and changing fast. [Help is welcome](CONTRIBUTING.md). [MIT license](LICENSE).
