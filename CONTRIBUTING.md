# Helping out

Ideas, bug reports and pull requests are all welcome, from beginners too.

## Reporting a problem

Say what you did, what you expected and what happened. Add your graphics card, the model, and the end of
`~/.local/share/doomforge/last-failure.log`. That log contains folder names from your computer, so read it first.

Results from other machines are useful as well, most of all from AMD, Intel and shared-memory ones like the DGX Spark. The
text that `doomforge --results --json` prints is all it takes. It has folder names in it too.

## Changing the code

```bash
cargo test
./run.sh --no-music
```

The tests do whole tuning runs with a stand-in for llama.cpp and for the graphics card (`tests/fake`), so you need
neither. `src/forge.rs` decides what gets tried. A new idea to try is one line in `ideas()`.

New work collects on the `next` branch. It moves to `main` once it has run on a real graphics card.

## The rules DOOMFORGE lives by

- **Respect the user.** No accounts, no telemetry, no network beyond the llama.cpp it starts on this machine.
- **Respect the hardware.** It should stay small and idle quietly. A new dependency needs a good reason.
- **Real numbers or nothing.** Everything on screen is measured. Estimates say they're estimates.
- **Plain English.** If a word needs looking up, explain it or use another one.
- **Speed only.** It never changes how the model picks its words, and it says so when a speed setting can change the wording.
