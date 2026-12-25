# Muse Glimmer 1.5 30B on an RTX 4090

DoomForge 0.2 development build, December 24, 2026. The tuned setup ran **2.46 times as fast**
as the faster default and **1.17 times as fast** as enabling DFlash by hand. This is one model
on one computer. See [all 21 models](rtx-4090.md) for the whole picture.

## Independent timing

Seconds per 500 generated tokens, including reading the prompt. Lower is better. Each round used a fresh
server for each setup, a warm-up, then four questions. Startup time is excluded.

| Setup | Round 1 | Round 2 | Round 3 | Median |
|---|---:|---:|---:|---:|
| Engine defaults | 10.04 | 10.05 | 10.19 | **10.05** |
| Defaults at 16,384 tokens | 10.06 | 10.06 | 10.04 | **10.06** |
| DFlash by hand | 5.09 | 4.77 | 4.71 | **4.77** |
| DoomForge | 4.09 | 3.78 | 4.14 | **4.09** |

The slowest tuned round took 4.14 seconds. The fastest round with either default
took 10.04 seconds.

## Where the time went

DoomForge saved the most time over manual DFlash on edits and the long prompt. For short chat, the
manual setup was faster. The table gives median seconds per 500 generated tokens for each question.
The overall score above averages the four questions within each round before taking the median.

| Task | Defaults | Same context | DFlash by hand | DoomForge |
|---|---:|---:|---:|---:|
| Short chat | 9.83 | 9.81 | 5.79 | 6.22 |
| Write code | 9.82 | 9.84 | 5.08 | 4.61 |
| Read tickets and write a report | 10.67 | 10.63 | 4.74 | 3.07 |
| Edit code | 9.97 | 9.91 | 3.77 | 2.11 |

46 of the 48 answers reached their output limit. The benchmark measures generation time up to that limit.
It doesn't grade how well the model answered these four questions. GPU load was sampled before each run,
so these timings can't rule out other activity during a question.

## What the tuner tested

The separate tuning rematch measured 50.7 tokens per second writing with stock settings and 210.2 with
the winner. Reading fell from 3,338 to 3,179 tokens per second. Both got 60 of 60 lookups right and finished
a long answer. The quiz only checks retrieval. Individual writing speeds varied widely across prompts.

The engine was llama.cpp build 13548. The model and helper were the INT4 Q4_K files. The manual setup used
a 16,384-token context and DFlash at its default lookahead. DoomForge used that context, one slot, DFlash
with a lookahead of 15, and reuse of text from the prompt. The comparison measures these settings together.

[Measurements and settings](muse-glimmer-4090.json) include the individual timings, with local paths reduced
to filenames and the launcher path removed. See [the test rules and procedure](../README.md).
