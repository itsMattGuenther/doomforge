---
name: doomforge
description: Finds the fastest llama.cpp settings for a local AI model on this Linux PC by timing them, and checks why models running in LM Studio, Ollama or llama.cpp are slow. Use when someone wants a local or GGUF model to run faster, asks which local models fit their graphics card, or asks why a local model is slow.
---

# DOOMFORGE without the screens

`doomforge` alone opens a full-screen program for people. Always pass one of the options below. Add `--json` to get JSON on stdout. Progress and errors go to stderr, and a failure has a non-zero exit code.

| Command | What it does | Cost |
|---|---|---|
| `doomforge --list --json` | This PC, the engine, every model found, whether each fits, and guesser files worth downloading | a second |
| `doomforge --check --json` | Models other apps are running now, and what slows them down | a second |
| `doomforge --results --json` | Everything tuned on this PC, with all measurements | a second |
| `doomforge --tune NAME --json` | Times the settings for one model | minutes, up to an hour without a graphics card |
| `doomforge --apps NAME --json` | How to use a tuned model in other apps. Writes an Ollama recipe file, doesn't install it | a second |
| `doomforge --keep on` | Starts a background service that offers tuned models to other apps. `off` removes it | changes the system |

NAME is any part of a name from `--list`. If it matches more than one, the error lists them.

## Before you tune

- Ask first. Tuning keeps the graphics card fully busy for minutes, and other programs that use the card make the times worthless.
- Run it in the background or with a long timeout. Stopping it is safe: nothing is saved.
- If it refuses, it says why: the card isn't used, the engine is too old, another program is on the card, or the PC runs on battery. Tell the person and fix the cause. `--anyway` skips these checks, so use it only when the person says so.
- `--context N` sets how many tokens the model can keep in mind. The choice is remembered.
- Check `guesser_elsewhere` first. It points to an existing file that may be worth trying. If `made_for_the_original_model` is true, it may not work with this variant.
- Ask before `--keep on`, and before downloading anything it suggests.

## Reading the result

- `in_plain_english` is the summary. Quote it instead of making up your own.
- For a winning setting, `before` and `after` come from the last race, on questions the earlier tests didn't use. With no winning setting both show stock.
- `stock_was_fastest: true` means nothing DOOMFORGE tried beat stock twice. `no_winner: true` means the defaults are a fallback. Check `unsettled`, `note` and `disturbed`.
- `tests_that_could_not_run` above 0 means it isn't settled. Look at `unsupported_tests` and `problem` in `tests`.
- `speed_range` shows how much individual answers varied when there was a big spread.
- `quiz` shows whether the answers stayed right. It catches a broken setting, not a slightly worse one.
- `out_of_date` is set when the model or the engine changed since. Tune again.
- `start_script` is a file that starts the model with these settings on http://127.0.0.1:8080. It needs no DOOMFORGE.

## Don't claim more than it measured

The times are for this PC, this model file, this llama.cpp and this context size. Don't carry them over to another PC, and don't promise the same gain inside Ollama or LM Studio: DOOMFORGE doesn't time those apps.
