# Helping out

Ideas, bug reports and pull requests are all welcome, from beginners too.

## Reporting a problem

Say what you did, what you expected and what happened. Add your graphics card, the model, and the end of
`~/.local/share/doomforge/last-failure.log`. That log contains folder names from your computer, so read it first.

Results from other machines are useful as well: the text that `doomforge --tune NAME` prints is all it takes.

## Changing the code

```bash
cargo test
./run.sh --no-music
```

`src/forge.rs` decides what gets tried. A new idea to try is one line in `ideas()`.

## The rules DOOMFORGE lives by

- **Respect the user.** No accounts, no telemetry, no network beyond the llama.cpp it starts on this machine.
- **Respect the hardware.** It should stay small and idle quietly. A new dependency needs a good reason.
- **Real numbers or nothing.** Everything on screen is measured. Estimates say they're estimates.
- **Plain English.** If a word needs looking up, explain it or use another one.
- **Speed only.** It never changes how the model picks its words, and it says so when a speed setting can change the wording.
