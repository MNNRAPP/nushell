use super::{PluginRegistryFile, PluginRegistryItem, PluginRegistryItemData};
use crate::{
    Category, PluginExample, PluginMetadata, PluginSignature, ShellError, Signature, SyntaxShape,
    Type, Value,
};
use pretty_assertions::assert_eq;
use std::io::{Cursor, Write};

fn foo_plugin() -> PluginRegistryItem {
    PluginRegistryItem {
        name: "foo".into(),
        filename: "/path/to/nu_plugin_foo".into(),
        shell: None,
        data: PluginRegistryItemData::Valid {
            metadata: PluginMetadata {
                version: Some("0.1.0".into()),
            },
            commands: vec![PluginSignature {
                sig: Signature::new("foo")
                    .input_output_type(Type::Int, Type::List(Box::new(Type::Int)))
                    .category(Category::Experimental),
                examples: vec![PluginExample {
                    example: "16 | foo".into(),
                    description: "powers of two up to 16".into(),
                    result: Some(Value::test_list(vec![
                        Value::test_int(2),
                        Value::test_int(4),
                        Value::test_int(8),
                        Value::test_int(16),
                    ])),
                }],
            }],
        },
    }
}

fn bar_plugin() -> PluginRegistryItem {
    PluginRegistryItem {
        name: "bar".into(),
        filename: "/path/to/nu_plugin_bar".into(),
        shell: None,
        data: PluginRegistryItemData::Valid {
            metadata: PluginMetadata {
                version: Some("0.2.0".into()),
            },
            commands: vec![PluginSignature {
                sig: Signature::new("bar")
                    .description("overwrites files with random data")
                    .switch("force", "ignore errors", Some('f'))
                    .required(
                        "path",
                        SyntaxShape::Filepath,
                        "file to overwrite with random data",
                    )
                    .category(Category::Experimental),
                examples: vec![],
            }],
        },
    }
}

#[test]
fn roundtrip() -> Result<(), ShellError> {
    let mut plugin_registry_file = PluginRegistryFile {
        nushell_version: env!("CARGO_PKG_VERSION").to_owned(),
        plugins: vec![foo_plugin(), bar_plugin()],
    };

    let mut output = vec![];

    plugin_registry_file.write_to(&mut output, None)?;

    let read_file = PluginRegistryFile::read_from(Cursor::new(&output[..]), None)?;

    assert_eq!(plugin_registry_file, read_file);

    Ok(())
}

#[test]
fn roundtrip_invalid() -> Result<(), ShellError> {
    let mut plugin_registry_file = PluginRegistryFile {
        nushell_version: env!("CARGO_PKG_VERSION").to_owned(),
        plugins: vec![PluginRegistryItem {
            name: "invalid".into(),
            filename: "/path/to/nu_plugin_invalid".into(),
            shell: None,
            data: PluginRegistryItemData::Invalid,
        }],
    };

    let mut output = vec![];

    plugin_registry_file.write_to(&mut output, None)?;

    let read_file = PluginRegistryFile::read_from(Cursor::new(&output[..]), None)?;

    assert_eq!(plugin_registry_file, read_file);

    Ok(())
}

#[test]
fn upsert_new() {
    let mut file = PluginRegistryFile::new();

    file.plugins.push(foo_plugin());

    file.upsert_plugin(bar_plugin());

    assert_eq!(2, file.plugins.len());
}

/// Same ceiling and error text as the `from msgpack` / `from msgpackz` tests in `nu-command`.
const MAX_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;
const LIMIT_ERROR: &str = "decompressed data exceeds limit";

fn brotli_wrap(raw: &[u8]) -> Vec<u8> {
    let mut compressed = Vec::new();
    {
        let mut encoder = brotli::CompressorWriter::new(&mut compressed, 4096, 1, 20);
        encoder.write_all(raw).expect("brotli compress");
    }
    compressed
}

fn assert_limit(err: &ShellError) {
    let text = format!("{err}\n{err:?}");
    assert!(
        text.contains(LIMIT_ERROR),
        "expected `{LIMIT_ERROR}` before the decompressed buffer is allocated, got {text}"
    );
}

#[test]
fn read_from_rejects_expanded_string_over_limit() {
    let mut registry = PluginRegistryFile::new();
    registry.nushell_version = "a".repeat(MAX_DECOMPRESSED_BYTES + 1);
    registry.plugins.clear();

    let mut raw = Vec::new();
    rmp_serde::encode::write_named(&mut raw, &registry).expect("encode registry");
    let compressed = brotli_wrap(&raw);
    assert!(
        compressed.len() < 4096,
        "fixture should be a small brotli stream, got {} bytes compressing {} bytes",
        compressed.len(),
        raw.len()
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("plugin.msgpackz");
    std::fs::write(&path, &compressed).expect("write registry");
    let mut file = std::fs::File::open(&path).expect("open registry");

    match PluginRegistryFile::read_from(&mut file, None) {
        Ok(_) => panic!(
            "plugin registry reader accepted {} decompressed bytes from {} compressed bytes",
            raw.len(),
            compressed.len()
        ),
        Err(err) => assert_limit(&err),
    }
}

#[test]
fn upsert_replace() {
    let mut file = PluginRegistryFile::new();

    file.plugins.push(foo_plugin());

    let mut mutated_foo = foo_plugin();
    mutated_foo.shell = Some("/bin/sh".into());

    file.upsert_plugin(mutated_foo);

    assert_eq!(1, file.plugins.len());
    assert_eq!(Some("/bin/sh".into()), file.plugins[0].shell);
}
