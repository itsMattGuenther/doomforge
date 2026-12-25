# Does DOOMFORGE earn its place?

These rules were written on 2026-12-24, before any version 0.2 result existed. `prove.py` does the timing. It shares no
code and no questions with DOOMFORGE, and measures what a person feels: seconds from asking to the end of the answer.

Each model runs four ways, in mixed order, with a fresh start each time:

- **default**: llama.cpp with no settings at all, including its own memory fitting
- **room**: the same, with DOOMFORGE's context size, so that context alone can't explain a gain
- **by hand**: `room` plus the one setting that a guide would tell you to add
- **tuned**: exactly what DOOMFORGE chose

## The four tests

1. **Real gain.** "Noticeable" means at least 1.25 times as fast as the better of `default` and `room`, over all the
   questions together. A gain within the spread between repeats counts as no gain.
2. **Enough models.** Passes if at least 7 of the 21 models here gain noticeably with the files already on disk.
   Models that weren't run are listed as estimates and never counted as measured.
3. **Answers hold up.** Fails if any tuned model gets 3 or more fewer of the 60 quiz questions right, or breaks down.
4. **Better than by hand.** Passes if `tuned` is at least 1.10 times as fast as `by hand` on at least half of the models
   that gain noticeably. If it fails, the tool's worth is in finding the setting and checking it, and nothing more may
   be claimed.

Failing 1 or 2 means that the tool, as a tuner, isn't worth releasing.

## Running the comparison

Choose the manual setting before looking at the winning flags. For a Muse Glimmer model with DFlash, enable its
helper and leave the lookahead at the engine default. Use the same standalone llama-server binary for both commands.
The first command saves the tuning result as usual. Both JSON files include local paths.

```bash
doomforge --llama "$(dirname "$ENGINE")" --tune Muse-Glimmer --json > tune.json
python3 bench/prove.py "$ENGINE" "$MODEL" times.json \
  --by-hand="--spec-type draft-dflash -md '$HELPER'" --result tune.json
```

Set `ENGINE`, `MODEL` and `HELPER` to the full paths of llama-server, the model and its DFlash file.
The benchmark reads the context, winning options and final quiz scores from the tuning result. It uses a single
slot for the tuned run, as DOOMFORGE does. It asks its own four questions and measures elapsed time separately.
The quiz is from the original race. It isn't an independent accuracy test.

Each of three rounds runs all four setups in a different order. Each question counts equally, in seconds per
500 generated tokens including prompt processing. The comparison uses the median round time for each setup.
For a noticeable gain the slowest tuned round must also beat the fastest round of both baselines. The manual
comparison uses the 1.10 threshold above. The JSON records each question, including elapsed time, time to first
token and answer length. Check the raw lengths as well, since answers can vary.

A failed run, an interrupted benchmark or a single round leaves `comparison` empty. The file updates after every
run. The load snapshot before each run can't detect other programs starting during a question. Keep the machine
quiet throughout. One model only tests that model.

## Results

[21 models on an RTX 4090](results/rtx-4090.md): 5 gained noticeably, so it fails test 2. It fails test 4 too.
