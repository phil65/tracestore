//! jq filters on our types, with [jaq](https://github.com/01mf02/jaq) as a library.
//!
//! jaq has no means to stop a filter, but asks for its data at every step: [`Guard`] looks at the
//! time there and leaves the filter by unwinding. So this needs `panic = "unwind"`. A filter has
//! a thread of its own with a large stack, whose depth is watched, too: running out of it would
//! end the process.

mod value;

use std::any::Any;
use std::cell::Cell;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use jaq_core::compile::Undefined;
use jaq_core::data::HasLut;
use jaq_core::load::{self, Arena, File, Loader};
use jaq_core::{Compiler, Ctx, DataT, Lut, Vars, native, unwrap_valr};
use jaq_json::Val;
use serde_json::value::RawValue;

use crate::sessions::{Stop, Stopped};
pub(crate) use value::{name, value};

const STACK: usize = 64 << 20;
/// How much of it a filter can use; the rest is for what goes on between two looks at it.
const STACK_USED: usize = 48 << 20;
/// How many steps a filter makes between two looks at the time.
const STEPS: u32 = 1024;
/// A longer filter could need more stack to be compiled than this: 16 KB for each level, of which
/// there can be one with every byte.
const LONGEST: usize = 1 << 14;
const STACK_TO_COMPILE: usize = LONGEST << 14;
/// Of an error, which can have a whole session in it.
const ERROR_CHARS: usize = 400;

/// They would print, end the process, or show the environment variables of the program.
const LEFT_OUT: [&str; 7] = [
    "debug",
    "debug_empty",
    "stderr",
    "stderr_empty",
    "halt",
    "halt_error",
    "env",
];

/// A compiled jq filter. It can be used by many threads at once.
///
/// It has what jaq has, which is nearly all of jq 1.8, but for `env`, `$ENV`, `input`, `debug`,
/// `stderr`, `halt`, `halt_error` and modules.
pub struct Jq {
    filter: jaq_core::Filter<Kind>,
}

impl fmt::Debug for Jq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jq").finish_non_exhaustive()
    }
}

/// Why a text isn't a jq filter, with the place.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a jq filter: {0}")]
pub struct JqError(String);

impl Jq {
    /// # Errors
    /// If it isn't a filter, or uses something that isn't there.
    pub fn new(code: &str) -> Result<Self, JqError> {
        if code.len() > LONGEST {
            let message = format!("it has more than {LONGEST} bytes");
            return Err(JqError(message));
        }
        let compiled =
            with_stack(STACK_TO_COMPILE, || compile(code)).map_err(|error| error.to_string());
        let filter = compiled.and_then(|compiled| compiled).map_err(JqError)?;
        Ok(Self { filter })
    }

    /// The outputs for one input, which is made in the filter's own thread.
    pub(crate) fn run(
        &self,
        input: impl FnOnce() -> Result<Val, serde_json::Error> + Send,
        stop: &Stop,
        limits: &Limits,
    ) -> Outcome {
        with_stack(STACK, || self.run_here(input, stop, limits)).unwrap_or_else(|error| Outcome {
            error: Some(error.to_string()),
            ..Outcome::default()
        })
    }

    fn run_here(
        &self,
        input: impl FnOnce() -> Result<Val, serde_json::Error>,
        stop: &Stop,
        limits: &Limits,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        let guard = Guard::new(stop);
        let run = || -> Result<(), String> {
            let input = input().map_err(|error| error.to_string())?;
            let data = Data {
                lut: &self.filter.lut,
                guard: &guard,
            };
            let outputs = self
                .filter
                .id
                .run((Ctx::<Kind>::new(data, Vars::new([])), input));
            let mut size = 0;
            for output in outputs.map(unwrap_valr) {
                let text = match output {
                    Ok(output) => value::json(&output, limits.bytes)?,
                    Err(error) => return Err(shortened(error)),
                };
                size += text.len();
                let text = RawValue::from_string(text).map_err(|error| error.to_string())?;
                outcome.values.push(text);
                // One more than there can be: who puts the outputs together sees that some
                // are missing
                if size > limits.bytes || outcome.values.len() > limits.outputs {
                    break;
                }
            }
            Ok(())
        };
        match catch_unwind(AssertUnwindSafe(run)) {
            Ok(done) => outcome.error = done.err(),
            Err(cause) => match cause.downcast_ref::<Interrupted>() {
                Some(Interrupted::Stopped(why)) => outcome.stopped = Some(*why),
                Some(Interrupted::TooDeep) => {
                    outcome.error = Some("the filter calls itself or nests too deep".into());
                }
                None => outcome.error = Some(format!("jq failed: {}", panicked(&*cause))),
            },
        }
        outcome
    }
}

/// How much a query can return. What is one too many ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub outputs: usize,
    /// Of the outputs as JSON, in all.
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            outputs: 1000,
            bytes: 1 << 20,
        }
    }
}

/// What a filter gave for one input, up to an error or the end of the time.
#[derive(Default)]
pub(crate) struct Outcome {
    pub values: Vec<Box<RawValue>>,
    pub error: Option<String>,
    pub stopped: Option<Stopped>,
}

fn with_stack<T: Send>(size: usize, work: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(size);
        let thread = thread.spawn_scoped(scope, work)?;
        Ok(thread.join().unwrap_or_else(|cause| resume_unwind(cause)))
    })
}

/// An error with the values in it cut off.
fn shortened(error: jaq_json::Error) -> String {
    let mut text = match error.into_val() {
        // As jq shows `error("...")`
        Val::TStr(text) => String::from_utf8_lossy(&text).into_owned(),
        other => other.to_string(),
    };
    if let Some((end, _)) = text.char_indices().nth(ERROR_CHARS) {
        text.truncate(end);
        text.push_str("...");
    }
    text
}

fn panicked(cause: &(dyn Any + Send)) -> &str {
    let text = cause.downcast_ref::<String>().map(String::as_str);
    text.or_else(|| cause.downcast_ref::<&str>().copied())
        .unwrap_or("for an unknown reason")
}

/// What jaq hands through a run.
struct Kind;

#[derive(Clone, Copy)]
struct Data<'a> {
    lut: &'a Lut<Kind>,
    guard: &'a Guard<'a>,
}

impl DataT for Kind {
    type V<'a> = Val;
    type Data<'a> = Data<'a>;
}

impl<'a> HasLut<'a, Kind> for Data<'a> {
    fn lut(&self) -> &'a Lut<Kind> {
        self.guard.check();
        self.lut
    }
}

/// Ends a filter that takes too long or calls itself too often.
struct Guard<'a> {
    stop: &'a Stop,
    steps: Cell<u32>,
    /// Where the stack was at the start.
    base: usize,
}

enum Interrupted {
    Stopped(Stopped),
    TooDeep,
}

impl<'a> Guard<'a> {
    fn new(stop: &'a Stop) -> Self {
        Self {
            stop,
            steps: Cell::new(0),
            base: here(),
        }
    }

    fn check(&self) {
        // Not a panic: that would be printed
        if self.base.abs_diff(here()) > STACK_USED {
            resume_unwind(Box::new(Interrupted::TooDeep));
        }
        let steps = self.steps.get().wrapping_add(1);
        self.steps.set(steps);
        if steps.is_multiple_of(STEPS)
            && let Some(why) = self.stop.reason()
        {
            resume_unwind(Box::new(Interrupted::Stopped(why)));
        }
    }
}

/// About where the stack is.
#[inline(never)]
fn here() -> usize {
    let local = 0_u8;
    std::ptr::from_ref(std::hint::black_box(&local)).addr()
}

fn compile(code: &str) -> Result<jaq_core::Filter<Kind>, String> {
    let there = |name: &str| !LEFT_OUT.contains(&name);
    let defs = jaq_core::defs()
        .chain(jaq_std::defs())
        .chain(jaq_json::defs())
        .filter(|def| there(def.name));
    let funs = jaq_core::funs::<Kind>()
        .chain(jaq_std::funs())
        .chain(jaq_json::funs())
        .filter(|fun| there(fun.0) && fun.0 != "range")
        .chain([range()]);
    let arena = Arena::default();
    let file = File { code, path: () };
    let modules = Loader::new(defs).load(&arena, file).map_err(|errors| {
        let places = errors.into_iter().flat_map(|(_, error)| match error {
            load::Error::Io(errors) => {
                let place = |(path, error): (&str, String)| describe(code, path, &error);
                errors.into_iter().map(place).collect::<Vec<_>>()
            }
            load::Error::Lex(errors) => {
                let place = |(expected, found): (load::lex::Expect<&str>, &str)| {
                    describe(code, found, &format!("expected {}", expected.as_str()))
                };
                errors.into_iter().map(place).collect()
            }
            load::Error::Parse(errors) => {
                let place = |(expected, found): (load::parse::Expect<&str>, &str)| {
                    describe(code, found, &format!("expected {}", expected.as_str()))
                };
                errors.into_iter().map(place).collect()
            }
        });
        places.collect::<Vec<_>>().join("; ")
    })?;
    let compiled = Compiler::default().with_funs(funs).compile(modules);
    compiled.map_err(|errors| {
        let undefined = errors.into_iter().flat_map(|(_, errors)| errors);
        let places = undefined.map(|(name, kind)| {
            let count = match kind {
                Undefined::Filter(count) => format!("/{count}"),
                _ => String::new(),
            };
            let message = format!("there is no {} {name}{count}", kind.as_str());
            describe(code, name, &message)
        });
        places.collect::<Vec<_>>().join("; ")
    })
}

/// A message with the line and column of `part`, which is a piece of `code`.
fn describe(code: &str, part: &str, message: &str) -> String {
    let at = part.as_ptr().addr().wrapping_sub(code.as_ptr().addr());
    let before = code.get(..at).unwrap_or(code);
    let line = before.matches('\n').count() + 1;
    let column = before
        .chars()
        .rev()
        .take_while(|char| *char != '\n')
        .count()
        + 1;
    let found = part.split_whitespace().next().unwrap_or("the end");
    let found: String = found.chars().take(20).collect();
    let found = match message.starts_with("expected") {
        true => format!(", found {found}"),
        false => String::new(),
    };
    let message = message.replace("expected nothing", "expected the end");
    format!("{message}{found} (line {line}, column {column})")
}

/// jaq's own `range/3` counts without a step in between, forever if it is told to.
fn range() -> native::Fun<Kind> {
    let count = native::v(3);
    native::run::<Kind>(("range", count, |mut cv| {
        let by = cv.0.pop_var();
        let to = cv.0.pop_var();
        let mut next = Some(Ok(cv.0.pop_var()));
        let guard = cv.0.data().guard;
        let up = by > Val::from(0_usize);
        let same = by == Val::from(0_usize);
        Box::new(std::iter::from_fn(move || {
            guard.check();
            let value = match next.take()? {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let inside = if up {
                value < to
            } else if same {
                value != to
            } else {
                value > to
            };
            if !inside {
                return None;
            }
            next = Some((value.clone() + by.clone()).map_err(Into::into));
            Some(Ok(value))
        }))
    }))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use super::*;

    fn run(code: &str, input: &Value, stop: &Stop) -> Outcome {
        let jq = Jq::new(code).unwrap();
        let limits = Limits {
            outputs: 10,
            bytes: 1000,
        };
        jq.run(|| value(input), stop, &limits)
    }

    fn outputs(code: &str, input: &Value) -> Vec<String> {
        let outcome = run(code, input, &Stop::default());
        assert_eq!((outcome.error, outcome.stopped), (None, None), "{code}");
        let values = outcome.values.iter();
        values.map(|value| value.get().to_owned()).collect()
    }

    #[test]
    fn values_stay_the_same() {
        let input = json!({"b": [null, true, -1, 1.0, 0.1, u64::MAX], "a": {"ä\"\n": "\u{1f600}"}});
        assert_eq!(outputs(".", &input), [input.to_string()]);
        // What JSON doesn't have
        let made = "nan, infinite, 1.50, 100000000000000000000, {(1): 2}, (\"ä\" | tobytes)";
        let expected = [
            "null",
            "null",
            "1.50",
            "100000000000000000000",
            r#"{"1":2}"#,
            r#""ä""#,
        ];
        assert_eq!(outputs(made, &Value::Null), expected);
        // More than a float can be, which JSON parsers refuse
        let huge = "1e500, -1e500, (reduce range(1100) as $_ (1; . * 2)), {\"a\": 1e500}, 1e-500";
        let expected = ["null", "null", "null", r#"{"a":null}"#, "1e-500"];
        assert_eq!(outputs(huge, &Value::Null), expected);
    }

    #[test]
    fn has_what_jq_has() {
        let input = json!([{"n": "a", "t": "2026-12-01T10:00:00Z"}, {"n": "b"}]);
        assert_eq!(
            outputs(
                r#"map(select(.n | test("^A"; "i")) | .t | fromdate)"#,
                &input
            ),
            ["[1796119200]"]
        );
        assert_eq!(outputs("group_by(.n) | length", &input), ["2"]);
        assert_eq!(outputs("[limit(2; repeat(1))]", &input), ["[1,1]"]);
        let ranges = "[range(3)], [range(1; 3)], [range(5; 0; -2)], [range(0; 1; 0.5)]";
        let expected = ["[0,1,2]", "[1,2]", "[5,3,1]", "[0,0.5]"];
        assert_eq!(outputs(ranges, &input), expected);
    }

    #[test]
    fn errors_tell_the_place() {
        let error = |code: &str| Jq::new(code).unwrap_err().to_string();
        let expected = "not a jq filter: there is no filter lenght/0 (line 2, column 3)";
        assert_eq!(error(".messages |\n  lenght"), expected);
        assert!(error(".a[").contains("line 1, column 4"));
        assert!(error("if . then 1").contains("expected else or end, found the end"));
        assert!(error(".a b").contains("expected the end, found b"));
        assert!(error("$x").contains("there is no variable $x"));
        for left_out in [
            "env",
            "$ENV",
            "halt",
            "debug",
            "input",
            "import \"a\" as a; .",
        ] {
            assert!(Jq::new(left_out).is_err(), "{left_out}");
        }
        assert!(Jq::new(&"-".repeat(LONGEST)).is_err());
        assert!(Jq::new(&"-".repeat(LONGEST + 1)).is_err());
    }

    #[test]
    fn an_error_keeps_what_was_before_it() {
        let outcome = run("1, error(\"no\"), 2", &Value::Null, &Stop::default());
        assert_eq!(
            (outcome.values.len(), outcome.error),
            (1, Some("no".into()))
        );
        let long = json!("x".repeat(10_000));
        let error = run(".[0]", &long, &Stop::default()).error.unwrap();
        assert!(error.len() < 2 * ERROR_CHARS);
    }

    #[test]
    fn outputs_are_limited() {
        let endless = run("repeat(1)", &Value::Null, &Stop::default());
        assert_eq!(endless.values.len(), 11);
        let large = run("repeat(\"x\" * 400)", &Value::Null, &Stop::default());
        assert_eq!(large.values.len(), 3);
        let error = |code| run(code, &Value::Null, &Stop::default()).error.unwrap();
        assert_eq!(error("\"x\" * 1000"), "an output has more than 1000 bytes");
        let deep = "reduce range(1000) as $i (0; [.])";
        assert_eq!(error(deep), "an output has more than 128 levels");
    }

    #[test]
    fn endless_filters_are_stopped() {
        for code in [
            "def f: f; f",
            "last(repeat(1))",
            "last(repeat(empty))",
            "last(range(infinite))",
            "[range(0; 1; 0)]",
            "until(false; .)",
            "reduce range(1e12) as $i (0; . + $i)",
            "first(range(1e12) | select(. < 0))",
        ] {
            let start = Instant::now();
            let stop = Stop::new(Some(Duration::from_millis(100)), None);
            let outcome = run(code, &Value::Null, &stop);
            assert_eq!(outcome.stopped, Some(Stopped::Timeout), "{code}");
            assert!(start.elapsed() < Duration::from_secs(20), "{code}");
        }
    }

    #[test]
    fn endless_recursion_is_an_error() {
        for code in [
            "def f: 1 + f; f",
            "def f: try f catch f; f",
            "def f: [f]; f",
        ] {
            let outcome = run(code, &Value::Null, &Stop::default());
            let expected = Some("the filter calls itself or nests too deep".into());
            assert_eq!(outcome.error, expected, "{code}");
        }
        // Builds without optimisations need much more stack for each level
        let depth = "def f: if . == 0 then 0 else (. - 1 | f) + 1 end; 1000 | f";
        assert_eq!(outputs(depth, &Value::Null), ["1000"]);
    }
}
