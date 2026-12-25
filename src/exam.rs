//! What the model has to do in every test, and the questions that check it still answers correctly.

/// The size of the work. A slow machine gets less of it, and the same in every test.
#[derive(Clone, Copy)]
pub struct Work {
    pub notes: usize,
    pub tokens: u32,
    pub essay: u32, // the one long answer at the end
}
pub const FULL: Work = Work { notes: 110, tokens: 200, essay: 1000 };
pub const SMALL: Work = Work { notes: 30, tokens: 100, essay: 200 };

pub const STORY: &str = "Write a long, detailed story that uses as many of these notes as possible.";
const CODE: &str = "Write a complete Python program, with comments, that loads these notes and searches, sorts and summarizes them.";

/// Both sides of the rematch get the same unseen tasks, with the same amount of reading.
pub fn prompts(count: usize, last: bool) -> [String; 2] {
    let (tasks, records) = if last {
        ([
            "Write a detailed mystery story about a missing item. Use clues from these notes to solve it.",
            "Write a complete Python program that finds duplicate items in these notes and prints a report by day. Include tests.",
        ], notes(count).replace("shelf", "drawer").replace("checked", "logged"))
    } else {
        ([STORY, CODE], notes(count))
    };
    tasks.map(|task| format!("{records}\n{task}"))
}

/// 110 notes are about 3,500 tokens, so reading speed gets a fair test too.
pub fn notes(count: usize) -> String {
    let a = ["amber", "quiet", "northern", "copper", "hollow", "early", "salted", "final"];
    let b = ["ledger", "harbour", "engine", "orchard", "signal", "lantern", "bridge"];
    (0..count)
        .map(|i| {
            let (day, item) = (i * 7 % 31 + 1, i * 29 % 211);
            format!("Note {i}: the {} {} was checked on day {day} and filed under shelf {}, next to item {item}.\n", a[i % 8], b[i % 7], shelf(i))
        })
        .collect()
}
fn shelf(note: usize) -> usize {
    note * 13 % 97
}

pub const SHEETS: usize = 6;
const PER_SHEET: usize = 10;
/// How many questions the quiz has.
pub const QUESTIONS: u32 = (SHEETS * PER_SHEET) as u32;

fn picked(sheet: usize, notes: usize) -> impl Iterator<Item = usize> {
    (0..PER_SHEET).map(move |i| (sheet * 5 + i * 11 + 3) % notes)
}

/// One sheet of the quiz: look up ten notes. It starts the answer itself, so any model knows what to do.
pub fn sheet(sheet: usize, count: usize) -> String {
    let list: Vec<String> = picked(sheet, count).map(|n| n.to_string()).collect();
    let first = &list[0];
    format!("{}\nWhich shelf is each of these notes filed under? Notes {}, in this order, one on each line.\n\nNote {first}: shelf", notes(count), list.join(", "))
}

/// How many of the ten answers are right.
pub fn grade(sheet: usize, count: usize, answer: &str) -> u32 {
    let text = format!("Note {}: shelf{answer}", picked(sheet, count).next().unwrap_or(0));
    let said = |line: &str| -> Option<(usize, usize)> {
        let (note, shelf) = line.trim().strip_prefix("Note ")?.split_once(": shelf")?;
        let digits: String = shelf.trim().chars().take_while(char::is_ascii_digit).collect();
        Some((note.parse().ok()?, digits.parse().ok()?))
    };
    let answers: std::collections::HashMap<usize, usize> = text.lines().filter_map(said).collect();
    picked(sheet, count).filter(|n| answers.get(n) == Some(&shelf(*n))).count() as u32
}

/// The start of a program that the model has to write out again with one name changed: like editing your own text.
pub fn edit(last: bool) -> String {
    let (from, to) = if last { ("search", "find_notes") } else { ("report", "summary") };
    format!("Here is a Python program:\n\n```python\n{PROGRAM}```\n\nHere is the same program, with the function `{from}` renamed to `{to}` and nothing else changed:\n\n```python\n")
}

const PROGRAM: &str = r#"import csv
import sys
from collections import defaultdict
from pathlib import Path


class Shelf:
    """One shelf, with the notes that are filed on it."""

    def __init__(self, number):
        self.number = number
        self.notes = []

    def add(self, note):
        self.notes.append(note)
        self.notes.sort(key=lambda n: n["day"])

    def busiest_day(self):
        days = defaultdict(int)
        for note in self.notes:
            days[note["day"]] += 1
        return max(days, key=days.get) if days else None


def load(path):
    """Reads the notes from a file with one note on each line."""
    shelves = {}
    with Path(path).open(newline="") as handle:
        for row in csv.DictReader(handle):
            row["day"] = int(row["day"])
            number = int(row["shelf"])
            shelves.setdefault(number, Shelf(number)).add(row)
    return shelves


def search(shelves, word):
    """Finds every note that mentions a word."""
    word = word.lower()
    for shelf in shelves.values():
        for note in shelf.notes:
            if word in note["text"].lower():
                yield shelf.number, note


def report(shelves):
    """Prints one line for each shelf."""
    for number in sorted(shelves):
        shelf = shelves[number]
        print(f"shelf {number}: {len(shelf.notes)} notes, busiest on day {shelf.busiest_day()}")


if __name__ == "__main__":
    everything = load(sys.argv[1])
    if len(sys.argv) > 2:
        for number, note in search(everything, sys.argv[2]):
            print(number, note["text"])
    else:
        report(everything)
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rematch_has_new_questions() {
        let first = prompts(FULL.notes, false);
        let last = prompts(FULL.notes, true);
        assert_eq!(last, prompts(FULL.notes, true));
        for (a, b) in first.iter().zip(&last) {
            assert_ne!(a.lines().next(), b.lines().next());
            assert_ne!(a.lines().last(), b.lines().last());
        }
        assert_ne!(edit(false), edit(true));
    }

    #[test]
    fn the_quiz_knows_its_own_answers() {
        for (work, i) in [FULL, SMALL].iter().flat_map(|w| (0..SHEETS).map(move |i| (w, i))) {
            let notes: Vec<usize> = picked(i, work.notes).collect();
            assert_eq!(notes.iter().collect::<std::collections::HashSet<_>>().len(), PER_SHEET);
            let right = format!(" {}\n", shelf(notes[0])) + &notes[1..].iter().map(|n| format!("Note {n}: shelf {}.\n", shelf(*n))).collect::<String>();
            assert_eq!(grade(i, work.notes, &right), 10);
            assert!(sheet(i, work.notes).ends_with("shelf"));
            assert_eq!(grade(i, work.notes, " 999\nI don't know"), 0);
        }
    }
}
