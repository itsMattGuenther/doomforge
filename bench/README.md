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
