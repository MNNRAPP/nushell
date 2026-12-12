//! `open` and `from nuon` must reject NUON nesting that would abort the process.
//!
//! These tests fail while that nesting overflows the stack, and pass once the
//! loader returns a nesting error. Depth 32 is ordinary data and must still load.
//!
//! The same `from nuon` command is also reached from:
//! - `http get` when the response type or URL extension selects `from nuon`
//!   (`transform_response_using_content_type` calls that command's `run`)
//! - `std/formats` `from ndnuon`, which runs `from nuon` on each line
//! - `std-rfc/kv`, which runs `from nuon` on stored values
//!
//! Those callers add no nesting limit of their own. The `from nuon` tests below
//! cover the command they invoke. The Nushell script parser used for `.nu`
//! source shares the recursive list/record walk, and is not covered here: that
//! path runs the file as code.

#[cfg(feature = "os")]
use std::path::{Path, PathBuf};

#[cfg(feature = "os")]
use nu_engine::eval_block;
use nu_protocol::{
    PipelineData, ShellError, Span, Value,
    debugger::WithoutDebug,
    engine::{Call, Command, EngineState, Stack, StateWorkingSet},
};

use crate::FromNuon;
#[cfg(feature = "os")]
use crate::Open;

const ACCEPTED_DEPTH: usize = 32;
const REJECTED_DEPTH: usize = 50_000;
const PRODUCT_MAIN_STACK_BYTES: usize = 8 * 1024 * 1024;

fn nested_list(depth: usize) -> String {
    let mut text = String::with_capacity(depth * 2 + 1);
    for _ in 0..depth {
        text.push('[');
    }
    text.push('1');
    for _ in 0..depth {
        text.push(']');
    }
    text
}

fn nested_record(depth: usize) -> String {
    let mut text = String::with_capacity(depth * 3 + 1);
    for _ in 0..depth {
        text.push_str("{a:");
    }
    text.push('1');
    for _ in 0..depth {
        text.push('}');
    }
    text
}

fn on_product_stack<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .name("nuon-product-stack".into())
        .stack_size(PRODUCT_MAIN_STACK_BYTES)
        .spawn(work)
        .expect("failed to spawn NUON parsing thread")
        .join()
        .expect("NUON parsing thread panicked instead of returning a ShellError")
}

fn error_text(err: &ShellError) -> String {
    let mut out = format!("{err}\n{err:?}\n");
    if let ShellError::GenericError { inner, .. } = err {
        for child in inner {
            out.push_str(&error_text(child));
        }
    }
    out
}

fn is_nesting_limit(err: &ShellError) -> bool {
    let text = error_text(err).to_ascii_lowercase();
    text.contains("nest") || text.contains("depth") || text.contains("recurs")
}

fn list_depth(value: &Value) -> usize {
    match value.as_list() {
        Ok(items) => 1 + items.first().map(list_depth).unwrap_or(0),
        Err(_) => 0,
    }
}

fn record_depth(value: &Value) -> usize {
    match value.as_record() {
        Ok(record) => match record.get("a") {
            Some(inner) => 1 + record_depth(inner),
            None => 0,
        },
        Err(_) => 0,
    }
}

fn assert_nesting_error(kind: &str, result: Result<Value, ShellError>) {
    match result {
        Err(err) => assert!(
            is_nesting_limit(&err),
            "{kind} must report a nesting limit, got {err:?}"
        ),
        Ok(value) => panic!("{kind} accepted nesting of {REJECTED_DEPTH}: {value:?}"),
    }
}

fn run_from_nuon(text: String) -> Result<Value, ShellError> {
    on_product_stack(move || {
        let engine_state = EngineState::new();
        let mut stack = Stack::new();
        let call = Call::new(Span::unknown());
        let input = PipelineData::Value(Value::string(text, Span::unknown()), None);
        FromNuon
            .run(&engine_state, &mut stack, &call, input)?
            .into_value(Span::unknown())
    })
}

#[cfg(feature = "os")]
fn engine_with_open() -> EngineState {
    let mut engine_state = nu_cmd_lang::create_default_context();
    let delta = {
        let mut working_set = StateWorkingSet::new(&engine_state);
        working_set.add_decl(Box::new(Open));
        working_set.add_decl(Box::new(FromNuon));
        working_set.render()
    };
    engine_state
        .merge_delta(delta)
        .expect("failed to register open and from nuon");
    engine_state
}

#[cfg(feature = "os")]
fn eval_source(src: String, cwd: PathBuf) -> Result<Value, ShellError> {
    on_product_stack(move || {
        let mut engine_state = engine_with_open();
        let mut stack = Stack::new();
        stack.add_env_var(
            "PWD".to_string(),
            Value::string(cwd.to_string_lossy().to_string(), Span::unknown()),
        );
        let mut working_set = StateWorkingSet::new(&engine_state);
        let block = nu_parser::parse(&mut working_set, None, src.as_bytes(), false);
        if let Some(err) = working_set.parse_errors.first() {
            panic!("test command failed to parse ({src}): {err:?}");
        }
        engine_state
            .merge_delta(working_set.render())
            .expect("failed to merge parsed command");
        let pipeline =
            eval_block::<WithoutDebug>(&engine_state, &mut stack, &block, PipelineData::empty())?;
        pipeline.body.into_value(Span::unknown())
    })
}

#[cfg(feature = "os")]
fn write_nuon(dir: &Path, name: &str, contents: &str) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create temp dir");
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write nuon file");
    path
}

#[cfg(feature = "os")]
fn temp_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("nuon-nesting-{name}-{}", std::process::id()))
}

#[test]
fn from_nuon_accepts_modest_list() {
    let value = run_from_nuon(nested_list(ACCEPTED_DEPTH)).expect("modest list");
    assert_eq!(list_depth(&value), ACCEPTED_DEPTH);
}

#[test]
fn from_nuon_accepts_modest_record() {
    let value = run_from_nuon(nested_record(ACCEPTED_DEPTH)).expect("modest record");
    assert_eq!(record_depth(&value), ACCEPTED_DEPTH);
}

#[test]
fn from_nuon_rejects_deep_list() {
    assert_nesting_error("from nuon list", run_from_nuon(nested_list(REJECTED_DEPTH)));
}

#[test]
fn from_nuon_rejects_deep_record() {
    assert_nesting_error(
        "from nuon record",
        run_from_nuon(nested_record(REJECTED_DEPTH)),
    );
}

#[cfg(feature = "os")]
#[test]
fn open_nuon_accepts_modest_list() {
    let dir = temp_dir("open-ok");
    let path = write_nuon(&dir, "modest.nuon", &nested_list(ACCEPTED_DEPTH));
    let src = format!("open '{}'", path.display());
    let value = eval_source(src, dir.clone()).expect("open of a modest nuon file");
    assert_eq!(list_depth(&value), ACCEPTED_DEPTH);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "os")]
#[test]
fn open_nuon_rejects_deep_list_without_aborting() {
    let dir = temp_dir("open-deep");
    let contents = nested_list(REJECTED_DEPTH);
    let path = write_nuon(&dir, "deep.nuon", &contents);
    let src = format!("open '{}'", path.display());
    assert_nesting_error("open deep.nuon", eval_source(src, dir.clone()));
    let after = std::fs::read_to_string(&path).expect("input file must still exist");
    assert_eq!(after, contents, "open must not modify the file it refuses");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "os")]
#[test]
fn open_uppercase_nuon_extension_rejects_deep_list() {
    let dir = temp_dir("open-upper");
    let path = write_nuon(&dir, "deep.NUON", &nested_list(REJECTED_DEPTH));
    let src = format!("open '{}'", path.display());
    assert_nesting_error("open deep.NUON", eval_source(src, dir.clone()));
    assert!(path.is_file());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(feature = "os")]
#[test]
fn open_raw_does_not_parse_nuon() {
    let dir = temp_dir("open-raw");
    let contents = nested_list(REJECTED_DEPTH);
    let path = write_nuon(&dir, "raw.nuon", &contents);
    let src = format!("open --raw '{}'", path.display());
    let value = eval_source(src, dir.clone()).expect("open --raw must not parse");
    let text = value.as_str().expect("raw file contents").to_string();
    assert_eq!(text, contents);
    let _ = std::fs::remove_dir_all(dir);
}
