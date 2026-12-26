//! Reads the text `cargo test` prints into a report: every test with its status,
//! and each failure with its message and location. Lines are fed as they arrive,
//! so a report is useful while the run is still going. Whether the task itself
//! succeeded never depends on it, and other tools' output leaves it empty.
use regex::Regex;
use std::sync::LazyLock;

use crate::MAX_MATCH_LINE;

/// Tests kept by name; later ones are only counted by their program's total.
pub const MAX_TESTS: usize = 20_000;
/// Failures kept with their message.
pub const MAX_FAILURES: usize = 500;
const MAX_MESSAGE_LINES: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestStatus {
    Passed,
    Failed,
    Ignored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestCase {
    pub name: String,
    pub status: TestStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestLocation {
    /// As printed: relative to the Cargo workspace, or absolute.
    pub path: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestFailure {
    /// Index into `TestReport::programs`.
    pub program: usize,
    pub name: String,
    /// What the test said; empty until, or unless, its details are printed.
    pub message: String,
    pub location: Option<TestLocation>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TestCounts {
    pub passed: usize,
    pub failed: usize,
    pub ignored: usize,
}

impl TestCounts {
    pub fn total(self) -> usize {
        self.passed + self.failed + self.ignored
    }

    fn add(&mut self, status: TestStatus) {
        match status {
            TestStatus::Passed => self.passed += 1,
            TestStatus::Failed => self.failed += 1,
            TestStatus::Ignored => self.ignored += 1,
        }
    }
}

/// One of the test programs Cargo runs in turn: a library's unit tests, a file
/// under `tests/`, or the documentation tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestProgram {
    /// How many tests it said it would run.
    pub announced: usize,
    pub cases: Vec<TestCase>,
    pub finished: bool,
    counts: TestCounts,
}

impl TestProgram {
    /// Its own closing totals when it printed them, otherwise what was seen.
    pub fn counts(&self) -> TestCounts {
        self.counts
    }

    /// Announced tests that have no result: still to come while the run is
    /// going, never finished once it is over.
    pub fn waiting(&self) -> usize {
        self.announced.saturating_sub(self.counts.total())
    }
}

#[derive(Default)]
pub struct TestReport {
    programs: Vec<TestProgram>,
    failures: Vec<TestFailure>,
    /// Names from Cargo's `Running …` lines. They come through another pipe than
    /// the results, so they are matched to the programs by order, not by time.
    labels: Vec<String>,
    stored: usize,
    reading: Reading,
}

#[derive(Default)]
enum Reading {
    #[default]
    Results,
    /// `test name ... ` was printed without a result: uncaptured output follows.
    Pending(String, Details),
    /// Inside a failure's `---- name stdout ----` block.
    Failure(String, Details),
}

/// The message and location inside the output of a failed test.
#[derive(Default)]
struct Details {
    first_line: Option<String>,
    message: Vec<String>,
    location: Option<TestLocation>,
    in_message: bool,
}

static STARTS: LazyLock<Regex> = LazyLock::new(|| regex(r"^running (\d+) tests?$"));
static ENDS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^test result: \S+ (\d+) passed; (\d+) failed; (\d+) ignored;"));
static RUNNING: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^\s+(?:Running (.+) \(.+\)|Doc-tests (.+))$"));
static BLOCK: LazyLock<Regex> = LazyLock::new(|| regex(r"^---- (.+) (?:stdout|stderr) ----$"));
static PANIC: LazyLock<Regex> =
    LazyLock::new(|| regex(r"panicked at (?:'(.*)', )?(.+?):(\d+):(\d+):?$"));
static NO_PANIC: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^note: test did not panic as expected(?: at (.+?):(\d+):(\d+))?$"));
static ARROW: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*--> (.+?):(\d+):(\d+)$"));

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

fn location(path: &str, line: &str, column: &str) -> Option<TestLocation> {
    Some(TestLocation {
        path: path.to_owned(),
        line: line.parse().ok()?,
        column: column.parse().ok()?,
    })
}

fn status_of(text: &str) -> Option<TestStatus> {
    let word = text.split([',', ' ']).next()?;
    match word {
        "ok" => Some(TestStatus::Passed),
        "FAILED" => Some(TestStatus::Failed),
        "ignored" => Some(TestStatus::Ignored),
        _ => None,
    }
}

impl Details {
    fn feed(&mut self, line: &str) {
        if let Some(found) = PANIC.captures(line) {
            if self.location.is_none() {
                self.location = location(&found[2], &found[3], &found[4]);
                self.message = found
                    .get(1)
                    .map(|old_style| vec![old_style.as_str().to_owned()])
                    .unwrap_or_default();
                self.in_message = found.get(1).is_none();
            }
        } else if let Some(found) = NO_PANIC.captures(line) {
            self.message = vec!["The test did not panic as expected".into()];
            if let (Some(path), Some(line), Some(column)) =
                (found.get(1), found.get(2), found.get(3))
            {
                self.location = location(path.as_str(), line.as_str(), column.as_str());
            }
        } else if self.in_message {
            let over = line.is_empty()
                || line.starts_with("note: run with `RUST_BACKTRACE")
                || line == "stack backtrace:";
            if over || self.message.len() >= MAX_MESSAGE_LINES {
                self.in_message = false;
            } else {
                self.message.push(line.to_owned());
            }
        } else if let Some(found) = ARROW.captures(line)
            && self.location.is_none()
        {
            self.location = location(&found[1], &found[2], &found[3]);
        } else if !line.trim().is_empty() {
            // A test that returns an error prints it last, after its own output.
            if self.first_line.is_none() || line.starts_with("Error: ") {
                self.first_line = Some(line.to_owned());
            }
        }
    }

    fn message(&self) -> String {
        if self.message.is_empty() {
            self.first_line.clone().unwrap_or_default()
        } else {
            self.message.join("\n")
        }
    }
}

impl TestReport {
    /// No test program has started, so this is not `cargo test` output (yet).
    pub fn is_empty(&self) -> bool {
        self.programs.is_empty()
    }

    pub fn programs(&self) -> &[TestProgram] {
        &self.programs
    }

    pub fn failures(&self) -> &[TestFailure] {
        &self.failures
    }

    /// What Cargo called a program, for example `unittests src/lib.rs`.
    pub fn label(&self, program: usize) -> Option<&str> {
        self.labels.get(program).map(String::as_str)
    }

    pub fn counts(&self) -> TestCounts {
        let mut sum = TestCounts::default();
        for program in &self.programs {
            sum.passed += program.counts.passed;
            sum.failed += program.counts.failed;
            sum.ignored += program.counts.ignored;
        }
        sum
    }

    pub fn waiting(&self) -> usize {
        self.programs.iter().map(TestProgram::waiting).sum()
    }

    /// Feed one output line, without its newline or colors.
    pub fn feed_line(&mut self, line: &str) {
        if line.len() > MAX_MATCH_LINE {
            return;
        }
        if let Some(found) = RUNNING.captures(line) {
            if self.labels.len() < MAX_TESTS {
                let label = found
                    .get(1)
                    .map(|name| name.as_str().to_owned())
                    .or_else(|| {
                        found
                            .get(2)
                            .map(|name| format!("Doc-tests {}", name.as_str()))
                    });
                self.labels.extend(label);
            }
            return;
        }
        if let Some(found) = STARTS.captures(line) {
            self.close();
            if self.programs.len() < MAX_TESTS {
                self.programs.push(TestProgram {
                    announced: found[1].parse().unwrap_or(0),
                    ..Default::default()
                });
            }
            return;
        }
        if self.programs.last().is_none_or(|program| program.finished) {
            return;
        }
        if let Some(found) = ENDS.captures(line) {
            self.close();
            let number = |group: usize| found[group].parse().unwrap_or(0);
            if let Some(program) = self.programs.last_mut() {
                program.counts = TestCounts {
                    passed: number(1),
                    failed: number(2),
                    ignored: number(3),
                };
                program.finished = true;
            }
            return;
        }
        if let Some(found) = BLOCK.captures(line) {
            self.close();
            self.reading = Reading::Failure(found[1].to_owned(), Details::default());
            return;
        }
        match &mut self.reading {
            Reading::Failure(..) if line == "failures:" => self.close(),
            Reading::Failure(_, details) => details.feed(line),
            Reading::Pending(name, details) => {
                if let Some(status) = status_of(line).filter(|_| !line.contains(' ')) {
                    let (name, details) = (std::mem::take(name), std::mem::take(details));
                    self.reading = Reading::Results;
                    self.record(name, status, &details);
                } else if line.starts_with("test ") && line.contains(" ... ") {
                    // Several tests share the output; their totals still come.
                    self.reading = Reading::Results;
                    self.result_line(line);
                } else {
                    details.feed(line);
                }
            }
            Reading::Results => self.result_line(line),
        }
    }

    /// `test name ... ok`, or `name --- FAILED` in quiet output.
    fn result_line(&mut self, line: &str) {
        if let Some(name) = line.strip_suffix(" --- FAILED") {
            self.record(name.to_owned(), TestStatus::Failed, &Details::default());
        } else if let Some((name, rest)) = line
            .strip_prefix("test ")
            .and_then(|rest| rest.split_once(" ... "))
        {
            let name = name.strip_suffix(" - should panic").unwrap_or(name);
            match status_of(rest) {
                Some(status) => self.record(name.to_owned(), status, &Details::default()),
                None => {
                    let mut details = Details::default();
                    details.feed(rest);
                    self.reading = Reading::Pending(name.to_owned(), details);
                }
            }
        }
    }

    fn record(&mut self, name: String, status: TestStatus, details: &Details) {
        if status == TestStatus::Failed {
            self.describe(&name, details);
        }
        let Some(program) = self.programs.last_mut() else {
            return;
        };
        program.counts.add(status);
        if self.stored < MAX_TESTS {
            self.stored += 1;
            program.cases.push(TestCase { name, status });
        }
    }

    /// Ends an open failure block and keeps what it said.
    fn close(&mut self) {
        if let Reading::Failure(name, details) = std::mem::take(&mut self.reading) {
            self.describe(&name, &details);
        }
    }

    fn describe(&mut self, name: &str, details: &Details) {
        let program = self.programs.len() - 1;
        let known = self
            .failures
            .iter()
            .position(|failure| failure.program == program && failure.name == name);
        let index = match known {
            Some(index) => index,
            None if self.failures.len() < MAX_FAILURES => {
                self.failures.push(TestFailure {
                    program,
                    name: name.to_owned(),
                    message: String::new(),
                    location: None,
                });
                self.failures.len() - 1
            }
            None => return,
        };
        let failure = &mut self.failures[index];
        let message = details.message();
        if !message.is_empty() {
            failure.message = message;
        }
        if details.location.is_some() {
            failure.location.clone_from(&details.location);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(text: &str) -> TestReport {
        let mut report = TestReport::default();
        text.lines().for_each(|line| report.feed_line(line));
        report
    }

    fn counts(passed: usize, failed: usize, ignored: usize) -> TestCounts {
        TestCounts {
            passed,
            failed,
            ignored,
        }
    }

    fn at(failure: &TestFailure) -> (&str, u32) {
        let location = failure.location.as_ref().expect("a location");
        (&location.path, location.line)
    }

    #[test]
    fn failures_ignored_tests_and_several_programs_are_read_from_one_run() {
        let report = report(include_str!("fixtures/cargo_test_failing.txt"));
        assert_eq!(report.programs().len(), 3);
        assert_eq!(report.counts(), counts(4, 3, 1));
        assert_eq!(report.waiting(), 0);
        assert_eq!(report.label(0), Some("unittests src/lib.rs"));
        assert_eq!(report.label(1), Some("tests/other.rs"));
        assert_eq!(report.label(2), Some("Doc-tests sample"));
        assert_eq!(report.programs()[0].cases[1].status, TestStatus::Ignored);

        let failure = |name: &str| {
            let found = report
                .failures()
                .iter()
                .find(|failure| failure.name == name);
            found.unwrap_or_else(|| panic!("{name}: {:?}", report.failures()))
        };
        assert_eq!(report.failures().len(), 3);
        let wrong = failure("tests::adds_wrong");
        assert_eq!(at(wrong), ("src/lib.rs", 11));
        assert_eq!(
            wrong.message,
            "assertion `left == right` failed: sums differ\n  left: 3\n right: 4"
        );
        assert_eq!(
            failure("tests::returns_error").message,
            "Error: \"no luck\""
        );
        assert_eq!(failure("tests::returns_error").location, None);
        let boom = failure("tests::should_boom");
        assert_eq!(at(boom), ("src/lib.rs", 19));
        assert_eq!(boom.message, "The test did not panic as expected");
    }

    #[test]
    fn a_passing_run_has_no_failures() {
        let report = report(include_str!("fixtures/cargo_test_passing.txt"));
        assert_eq!(report.counts(), counts(2, 0, 0));
        assert!(report.failures().is_empty() && report.programs()[0].finished);
    }

    #[test]
    fn an_interrupted_run_keeps_what_it_had_and_says_what_is_missing() {
        let report = report(include_str!("fixtures/cargo_test_interrupted.txt"));
        assert_eq!(report.counts(), counts(1, 0, 0));
        assert_eq!(report.waiting(), 1);
        assert!(!report.programs()[0].finished);
    }

    #[test]
    fn the_total_grows_as_each_program_starts() {
        let mut report = TestReport::default();
        let mut totals = Vec::new();
        for line in include_str!("fixtures/cargo_test_failing.txt").lines() {
            report.feed_line(line);
            let total = report.counts().total() + report.waiting();
            if totals.last() != Some(&total) {
                totals.push(total);
            }
        }
        assert_eq!(totals, [0, 5, 7, 8]);
    }

    #[test]
    fn quiet_output_names_failures_and_takes_the_rest_from_the_totals() {
        let report = report(include_str!("fixtures/cargo_test_quiet.txt"));
        assert_eq!(report.counts(), counts(1, 3, 1));
        assert_eq!(report.failures().len(), 3, "{:?}", report.failures());
        assert_eq!(report.programs()[0].cases.len(), 3);
    }

    #[test]
    fn uncaptured_output_between_a_test_and_its_result_is_not_a_result() {
        let report = report(include_str!("fixtures/cargo_test_uncaptured.txt"));
        assert_eq!(report.programs()[0].cases.len(), 5);
        assert_eq!(report.counts(), counts(1, 3, 1));
        let wrong = &report.failures()[0];
        assert_eq!(at(wrong), ("src/lib.rs", 11));
        assert!(
            wrong
                .message
                .starts_with("assertion `left == right` failed")
        );
        assert_eq!(report.failures()[1].message, "Error: \"no luck\"");
    }

    #[test]
    fn a_documentation_test_points_at_its_example() {
        let report = report(include_str!("fixtures/cargo_test_doctest.txt"));
        let failure = &report.failures()[0];
        assert_eq!(failure.name, "src/lib.rs - add (line 1)");
        assert_eq!(at(failure), ("src/lib.rs", 5));
        assert!(failure.message.starts_with("assertion"), "{failure:?}");
    }

    #[test]
    fn a_build_that_fails_and_other_tools_leave_it_empty() {
        assert!(report(include_str!("fixtures/cargo_test_broken.txt")).is_empty());
        assert!(report("running 3 tests from ./a.ts\ntest a ... ok (2ms)\n5 passed").is_empty());
        assert!(report("test alone ... ok").is_empty());
    }

    #[test]
    fn labels_that_arrive_late_still_belong_to_their_program() {
        let text = "running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured\nrunning 1 test\n     Running tests/one.rs (target/one)\n     Running tests/two.rs (target/two)\ntest b ... ok";
        let report = report(text);
        assert_eq!(report.label(0), Some("tests/one.rs"));
        assert_eq!(report.label(1), Some("tests/two.rs"));
        assert_eq!(report.counts(), counts(2, 0, 0));
    }

    #[test]
    fn older_panic_lines_and_huge_runs_are_handled() {
        let old = report(
            "running 1 test\ntest a ... FAILED\n\nfailures:\n\n---- a stdout ----\nthread 'a' panicked at 'went: wrong', src/x.rs:7:9\n\nfailures:\n    a\n",
        );
        assert_eq!(at(&old.failures()[0]), ("src/x.rs", 7));
        assert_eq!(old.failures()[0].message, "went: wrong");

        let mut many = TestReport::default();
        many.feed_line(&format!("running {} tests", MAX_TESTS + 5));
        for test in 0..MAX_TESTS + 5 {
            many.feed_line(&format!("test t{test} ... FAILED"));
        }
        assert_eq!(many.failures().len(), MAX_FAILURES);
        assert_eq!(many.programs()[0].cases.len(), MAX_TESTS);
        assert_eq!(many.counts().failed, MAX_TESTS + 5);
    }
}
