//! NUON must reject nesting that would overflow the thread stack.
//!
//! These tests fail while `from_nuon` aborts the process, and pass once parsing
//! and value conversion return an error past a fixed limit.
//!
//! `ACCEPTED_DEPTH` is ordinary data and must keep loading. `REJECTED_DEPTH` is
//! far past what an 8 MiB thread (the size of this process's main stack) can
//! recurse through in `nu_parser::parse` and `convert_to_value`.

use nu_protocol::{ShellError, Value};

use crate::from_nuon;

/// Nesting a caller can reasonably put in a data file.
const ACCEPTED_DEPTH: usize = 32;

/// Nesting that overflows an 8 MiB stack in the NUON parser and value walk.
const REJECTED_DEPTH: usize = 50_000;

/// Matches `ulimit -s` (8192 KiB) for the `nu` process main thread.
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

fn nested_table(depth: usize) -> String {
    let mut text = String::with_capacity(depth * 8 + 1);
    for _ in 0..depth {
        text.push_str("[[c]; [");
    }
    text.push('1');
    for _ in 0..depth {
        text.push_str("]]");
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

fn table_depth(value: &Value) -> usize {
    let Ok(rows) = value.as_list() else {
        return 0;
    };
    let Some(row) = rows.first() else {
        return 0;
    };
    match row.get_data_by_key("c") {
        Some(cell) if cell.as_int().is_ok() => 1,
        Some(cell) => 1 + table_depth(&cell),
        None => 0,
    }
}

fn assert_rejected(kind: &str, input: String) {
    let result = on_product_stack(move || from_nuon(&input, None));
    match result {
        Err(err) => {
            assert!(
                is_nesting_limit(&err),
                "{kind} nesting past the limit must be a nesting error, got {err:?}"
            );
        }
        Ok(value) => panic!("{kind} nesting of {REJECTED_DEPTH} was accepted: {value:?}"),
    }
}

#[test]
fn accepted_nested_list_loads() {
    let value = on_product_stack(|| from_nuon(&nested_list(ACCEPTED_DEPTH), None))
        .expect("a modest nested list is valid NUON");
    assert_eq!(list_depth(&value), ACCEPTED_DEPTH);
    let mut current = &value;
    for _ in 0..ACCEPTED_DEPTH {
        current = &current.as_list().expect("list")[0];
    }
    assert_eq!(current.as_int().expect("int"), 1);
}

#[test]
fn accepted_nested_record_loads() {
    let value = on_product_stack(|| from_nuon(&nested_record(ACCEPTED_DEPTH), None))
        .expect("a modest nested record is valid NUON");
    assert_eq!(record_depth(&value), ACCEPTED_DEPTH);
}

#[test]
fn accepted_nested_table_loads() {
    let value = on_product_stack(|| from_nuon(&nested_table(ACCEPTED_DEPTH), None))
        .expect("a modest nested table is valid NUON");
    assert_eq!(table_depth(&value), ACCEPTED_DEPTH);
}

#[test]
fn rejected_nested_list_returns_error() {
    assert_rejected("list", nested_list(REJECTED_DEPTH));
}

#[test]
fn rejected_nested_record_returns_error() {
    assert_rejected("record", nested_record(REJECTED_DEPTH));
}

#[test]
fn rejected_nested_table_returns_error() {
    assert_rejected("table", nested_table(REJECTED_DEPTH));
}
