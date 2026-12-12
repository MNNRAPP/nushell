use indexmap::IndexMap;
use itertools::Itertools;
use nu_engine::command_prelude::*;
use serde::de::Deserialize;

#[derive(Clone)]
pub struct FromYaml;

impl Command for FromYaml {
    fn name(&self) -> &str {
        "from yaml"
    }

    fn signature(&self) -> Signature {
        Signature::build("from yaml")
            .input_output_types(vec![(Type::String, Type::Any)])
            .category(Category::Formats)
    }

    fn description(&self) -> &str {
        "Parse text as .yaml/.yml and create table."
    }

    fn examples(&self) -> Vec<Example<'_>> {
        get_examples()
    }

    fn run(
        &self,
        _engine_state: &EngineState,
        _stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        from_yaml(input, head)
    }
}

#[derive(Clone)]
pub struct FromYml;

impl Command for FromYml {
    fn name(&self) -> &str {
        "from yml"
    }

    fn signature(&self) -> Signature {
        Signature::build("from yml")
            .input_output_types(vec![(Type::String, Type::Any)])
            .category(Category::Formats)
    }

    fn description(&self) -> &str {
        "Parse text as .yaml/.yml and create table."
    }

    fn run(
        &self,
        _engine_state: &EngineState,
        _stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        from_yaml(input, head)
    }

    fn examples(&self) -> Vec<Example<'_>> {
        get_examples()
    }
}

fn convert_yaml_value_to_nu_value(
    v: &serde_yaml::Value,
    span: Span,
    val_span: Span,
) -> Result<Value, ShellError> {
    let err_not_compatible_number = ShellError::UnsupportedInput {
        msg: "Expected a nu-compatible number in YAML input".to_string(),
        input: "value originates from here".into(),
        msg_span: span,
        input_span: val_span,
    };
    Ok(match v {
        serde_yaml::Value::Bool(b) => Value::bool(*b, span),
        serde_yaml::Value::Number(n) if n.is_i64() => {
            Value::int(n.as_i64().ok_or(err_not_compatible_number)?, span)
        }
        serde_yaml::Value::Number(n) if n.is_f64() => {
            Value::float(n.as_f64().ok_or(err_not_compatible_number)?, span)
        }
        serde_yaml::Value::String(s) => Value::string(s.to_string(), span),
        serde_yaml::Value::Sequence(a) => {
            let result: Result<Vec<Value>, ShellError> = a
                .iter()
                .map(|x| convert_yaml_value_to_nu_value(x, span, val_span))
                .collect();
            Value::list(result?, span)
        }
        serde_yaml::Value::Mapping(t) => {
            // Using an IndexMap ensures consistent ordering
            let mut collected = IndexMap::new();

            for (k, v) in t {
                // A ShellError that we re-use multiple times in the Mapping scenario
                let err_unexpected_map = ShellError::UnsupportedInput {
                    msg: format!("Unexpected YAML:\nKey: {k:?}\nValue: {v:?}"),
                    input: "value originates from here".into(),
                    msg_span: span,
                    input_span: val_span,
                };
                match (k, v) {
                    (serde_yaml::Value::Number(k), _) => {
                        collected.insert(
                            k.to_string(),
                            convert_yaml_value_to_nu_value(v, span, val_span)?,
                        );
                    }
                    (serde_yaml::Value::Bool(k), _) => {
                        collected.insert(
                            k.to_string(),
                            convert_yaml_value_to_nu_value(v, span, val_span)?,
                        );
                    }
                    (serde_yaml::Value::String(k), _) => {
                        collected.insert(
                            k.clone(),
                            convert_yaml_value_to_nu_value(v, span, val_span)?,
                        );
                    }
                    // Hard-code fix for cases where "v" is a string without quotations with double curly braces
                    // e.g. k = value
                    // value: {{ something }}
                    // Strangely, serde_yaml returns
                    // "value" -> Mapping(Mapping { map: {Mapping(Mapping { map: {String("something"): Null} }): Null} })
                    (serde_yaml::Value::Mapping(m), serde_yaml::Value::Null) => {
                        return m
                            .iter()
                            .take(1)
                            .collect_vec()
                            .first()
                            .and_then(|e| match e {
                                (serde_yaml::Value::String(s), serde_yaml::Value::Null) => {
                                    Some(Value::string("{{ ".to_owned() + s.as_str() + " }}", span))
                                }
                                _ => None,
                            })
                            .ok_or(err_unexpected_map);
                    }
                    (_, _) => {
                        return Err(err_unexpected_map);
                    }
                }
            }

            Value::record(collected.into_iter().collect(), span)
        }
        serde_yaml::Value::Tagged(t) => {
            let tag = &t.tag;

            match &t.value {
                serde_yaml::Value::String(s) => {
                    let val = format!("{tag} {s}").trim().to_string();
                    Value::string(val, span)
                }
                serde_yaml::Value::Number(n) => {
                    let val = format!("{tag} {n}").trim().to_string();
                    Value::string(val, span)
                }
                serde_yaml::Value::Bool(b) => {
                    let val = format!("{tag} {b}").trim().to_string();
                    Value::string(val, span)
                }
                serde_yaml::Value::Null => {
                    let val = format!("{tag}").trim().to_string();
                    Value::string(val, span)
                }
                v => convert_yaml_value_to_nu_value(v, span, val_span)?,
            }
        }
        serde_yaml::Value::Null => Value::nothing(span),
        x => unimplemented!("Unsupported YAML case: {:?}", x),
    })
}

pub fn from_yaml_string_to_value(s: &str, span: Span, val_span: Span) -> Result<Value, ShellError> {
    let mut documents = vec![];

    for document in serde_yaml::Deserializer::from_str(s) {
        let v: serde_yaml::Value =
            serde_yaml::Value::deserialize(document).map_err(|x| ShellError::UnsupportedInput {
                msg: format!("Could not load YAML: {x}"),
                input: "value originates from here".into(),
                msg_span: span,
                input_span: val_span,
            })?;
        documents.push(convert_yaml_value_to_nu_value(&v, span, val_span)?);
    }

    match documents.len() {
        0 => Ok(Value::nothing(span)),
        1 => Ok(documents.remove(0)),
        _ => Ok(Value::list(documents, span)),
    }
}

pub fn get_examples() -> Vec<Example<'static>> {
    vec![
        Example {
            example: "'a: 1' | from yaml",
            description: "Converts yaml formatted string to table",
            result: Some(Value::test_record(record! {
                "a" => Value::test_int(1),
            })),
        },
        Example {
            example: "'[ a: 1, b: [1, 2] ]' | from yaml",
            description: "Converts yaml formatted string to table",
            result: Some(Value::test_list(vec![
                Value::test_record(record! {
                    "a" => Value::test_int(1),
                }),
                Value::test_record(record! {
                    "b" => Value::test_list(
                        vec![Value::test_int(1), Value::test_int(2)],),
                }),
            ])),
        },
    ]
}

fn from_yaml(input: PipelineData, head: Span) -> Result<PipelineData, ShellError> {
    let (concat_string, span, metadata) = input.collect_string_strict(head)?;

    match from_yaml_string_to_value(&concat_string, head, span) {
        Ok(x) => {
            Ok(x.into_pipeline_data_with_metadata(metadata.map(|md| md.with_content_type(None))))
        }
        Err(other) => Err(other),
    }
}

#[cfg(test)]
mod test {
    use crate::Reject;
    use crate::{Metadata, MetadataSet};

    use super::*;
    use nu_cmd_lang::eval_pipeline_without_terminal_expression;
    use nu_protocol::Config;

    #[test]
    fn test_problematic_yaml() {
        struct TestCase {
            description: &'static str,
            input: &'static str,
            expected: Result<Value, ShellError>,
        }
        let tt: Vec<TestCase> = vec![
            TestCase {
                description: "Double Curly Braces With Quotes",
                input: r#"value: "{{ something }}""#,
                expected: Ok(Value::test_record(record! {
                    "value" => Value::test_string("{{ something }}"),
                })),
            },
            TestCase {
                description: "Double Curly Braces Without Quotes",
                input: r#"value: {{ something }}"#,
                expected: Ok(Value::test_record(record! {
                    "value" => Value::test_string("{{ something }}"),
                })),
            },
        ];
        let config = Config::default();
        for tc in tt {
            let actual = from_yaml_string_to_value(tc.input, Span::test_data(), Span::test_data());
            if actual.is_err() {
                assert!(
                    tc.expected.is_err(),
                    "actual is Err for test:\nTest Description {}\nErr: {:?}",
                    tc.description,
                    actual
                );
            } else {
                assert_eq!(
                    actual.unwrap().to_expanded_string("", &config),
                    tc.expected.unwrap().to_expanded_string("", &config)
                );
            }
        }
    }

    #[test]
    fn test_examples() {
        use crate::test_examples;

        test_examples(FromYaml {})
    }

    #[test]
    fn test_consistent_mapping_ordering() {
        let test_yaml = "- a: b
  b: c
- a: g
  b: h";

        // Before the fix this test is verifying, the ordering of columns in the resulting
        // table was non-deterministic. It would take a few executions of the YAML conversion to
        // see this ordering difference. This loop should be far more than enough to catch a regression.
        for ii in 1..1000 {
            let actual = from_yaml_string_to_value(test_yaml, Span::test_data(), Span::test_data());

            let expected: Result<Value, ShellError> = Ok(Value::test_list(vec![
                Value::test_record(record! {
                    "a" => Value::test_string("b"),
                    "b" => Value::test_string("c"),
                }),
                Value::test_record(record! {
                    "a" => Value::test_string("g"),
                    "b" => Value::test_string("h"),
                }),
            ]));

            // Unfortunately the eq function for Value doesn't compare well enough to detect
            // ordering errors in List columns or values.

            assert!(actual.is_ok());
            let actual = actual.ok().unwrap();
            let expected = expected.ok().unwrap();

            let actual_vals = actual.as_list().unwrap();
            let expected_vals = expected.as_list().unwrap();
            assert_eq!(expected_vals.len(), actual_vals.len(), "iteration {ii}");

            for jj in 0..expected_vals.len() {
                let actual_record = actual_vals[jj].as_record().unwrap();
                let expected_record = expected_vals[jj].as_record().unwrap();

                let actual_columns = actual_record.columns();
                let expected_columns = expected_record.columns();
                assert!(
                    expected_columns.eq(actual_columns),
                    "record {jj}, iteration {ii}"
                );

                let actual_vals = actual_record.values();
                let expected_vals = expected_record.values();
                assert!(expected_vals.eq(actual_vals), "record {jj}, iteration {ii}")
            }
        }
    }

    #[test]
    fn test_convert_yaml_value_to_nu_value_for_tagged_values() {
        struct TestCase {
            input: &'static str,
            expected: Result<Value, ShellError>,
        }

        let test_cases: Vec<TestCase> = vec![
            TestCase {
                input: "Key: !Value ${TEST}-Test-role",
                expected: Ok(Value::test_record(record! {
                    "Key" => Value::test_string("!Value ${TEST}-Test-role"),
                })),
            },
            TestCase {
                input: "Key: !Value test-${TEST}",
                expected: Ok(Value::test_record(record! {
                    "Key" => Value::test_string("!Value test-${TEST}"),
                })),
            },
            TestCase {
                input: "Key: !Value",
                expected: Ok(Value::test_record(record! {
                    "Key" => Value::test_string("!Value"),
                })),
            },
            TestCase {
                input: "Key: !True",
                expected: Ok(Value::test_record(record! {
                    "Key" => Value::test_string("!True"),
                })),
            },
            TestCase {
                input: "Key: !123",
                expected: Ok(Value::test_record(record! {
                    "Key" => Value::test_string("!123"),
                })),
            },
        ];

        for test_case in test_cases {
            let doc = serde_yaml::Deserializer::from_str(test_case.input);
            let v: serde_yaml::Value = serde_yaml::Value::deserialize(doc.last().unwrap()).unwrap();
            let result = convert_yaml_value_to_nu_value(&v, Span::test_data(), Span::test_data());
            assert!(result.is_ok());
            assert!(result.ok().unwrap() == test_case.expected.ok().unwrap());
        }
    }

    #[test]
    fn test_content_type_metadata() {
        let mut engine_state = Box::new(EngineState::new());
        let delta = {
            let mut working_set = StateWorkingSet::new(&engine_state);

            working_set.add_decl(Box::new(FromYaml {}));
            working_set.add_decl(Box::new(Metadata {}));
            working_set.add_decl(Box::new(MetadataSet {}));
            working_set.add_decl(Box::new(Reject {}));

            working_set.render()
        };

        engine_state
            .merge_delta(delta)
            .expect("Error merging delta");

        let cmd = r#""a: 1\nb: 2" | metadata set --content-type 'application/yaml' --datasource-ls | from yaml | metadata | reject span | $in"#;
        let result = eval_pipeline_without_terminal_expression(
            cmd,
            std::env::temp_dir().as_ref(),
            &mut engine_state,
        );
        assert_eq!(
            Value::test_record(record!("source" => Value::test_string("ls"))),
            result.expect("There should be a result")
        )
    }

    /// Alias bomb used by the security tests.
    ///
    /// `base` copies of a string are anchored, then each of `levels` sequences
    /// repeats the previous anchor `fanout` times. serde_yaml 0.9.34 (the
    /// version in Cargo.lock) turns that into owned values. Its repetition
    /// limit is `events.len() * 100` alias jumps (`serde_yaml` `de.rs` jump),
    /// which this shape stays under: a 1470-byte document with base=200,
    /// fanout=10, levels=3 deserializes successfully and the `root` key holds
    /// 200_000 strings.
    fn alias_bomb(base_width: usize, fanout: usize, levels: usize) -> String {
        let mut document = String::new();
        document.push_str("a: &a\n");
        for _ in 0..base_width {
            document.push_str("  - x\n");
        }
        let mut previous = "a".to_string();
        for level in 0..levels {
            let name = format!("n{level}");
            document.push_str(&format!("{name}: &{name}\n"));
            for _ in 0..fanout {
                document.push_str(&format!("  - *{previous}\n"));
            }
            previous = name;
        }
        document.push_str(&format!("root: *{previous}\n"));
        document
    }

    fn count_strings(value: &Value) -> usize {
        if value.as_str().is_ok() {
            return 1;
        }
        if let Ok(list) = value.as_list() {
            return list.iter().map(count_strings).sum();
        }
        if let Ok(record) = value.as_record() {
            return record.values().map(count_strings).sum();
        }
        0
    }

    fn resident_kib() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        status
            .lines()
            .find_map(|line| {
                let rest = line.strip_prefix("VmRSS:")?;
                rest.split_whitespace().next()?.parse().ok()
            })
            .unwrap_or(0)
    }

    #[test]
    fn yaml_alias_expansion_from_yaml_string_is_rejected() {
        let document = alias_bomb(200, 10, 3);
        let source_bytes = document.len();
        let before = resident_kib();
        let result = from_yaml_string_to_value(&document, Span::test_data(), Span::test_data());
        let after = resident_kib();
        let expanded = result.as_ref().ok().map(count_strings).unwrap_or(0);
        assert!(
            result.is_err() && after.saturating_sub(before) < 32 * 1024,
            "from_yaml_string_to_value expanded a {source_bytes}-byte alias bomb (is_err={}, expanded_strings={expanded}, rss_growth_kib={})",
            result.is_err(),
            after.saturating_sub(before),
        );
    }

    #[test]
    fn yaml_alias_expansion_later_document_is_rejected() {
        let document = format!("safe: true\n---\n{}", alias_bomb(200, 10, 3));
        let source_bytes = document.len();
        let before = resident_kib();
        let result = from_yaml_string_to_value(&document, Span::test_data(), Span::test_data());
        let after = resident_kib();
        let expanded = result.as_ref().ok().map(count_strings).unwrap_or(0);
        assert!(
            result.is_err() && after.saturating_sub(before) < 32 * 1024,
            "a later YAML document in the same stream expanded a {source_bytes}-byte alias bomb (is_err={}, expanded_strings={expanded}, rss_growth_kib={})",
            result.is_err(),
            after.saturating_sub(before),
        );
    }

    fn engine_with_yaml_commands() -> Box<EngineState> {
        let mut engine_state = Box::new(EngineState::new());
        let delta = {
            let mut working_set = StateWorkingSet::new(&engine_state);
            working_set.add_decl(Box::new(FromYaml {}));
            working_set.add_decl(Box::new(FromYml {}));
            #[cfg(feature = "os")]
            working_set.add_decl(Box::new(crate::Open {}));
            working_set.render()
        };
        engine_state
            .merge_delta(delta)
            .expect("Error merging delta");
        engine_state
    }

    fn eval_nu(
        src: &str,
        cwd: &std::path::Path,
        engine_state: &mut Box<EngineState>,
    ) -> Result<Value, ShellError> {
        let (block, mut working_set) = nu_cmd_lang::parse(src, engine_state);
        working_set.add_block(block.clone());
        engine_state
            .merge_delta(working_set.render())
            .expect("Error merging delta");
        let mut stack = Stack::new().collect_value();
        stack.add_env_var(
            "PWD".to_string(),
            Value::string(cwd.to_string_lossy().to_string(), Span::test_data()),
        );
        nu_engine::eval_block::<nu_protocol::debugger::WithoutDebug>(
            engine_state,
            &mut stack,
            &block,
            PipelineData::empty(),
        )
        .and_then(|data| data.body.into_value(Span::test_data()))
    }

    fn assert_nu_rejects_alias_bomb(
        label: &str,
        src: &str,
        cwd: &std::path::Path,
        source_bytes: usize,
    ) {
        let mut engine_state = engine_with_yaml_commands();
        let before = resident_kib();
        let result = eval_nu(src, cwd, &mut engine_state);
        let after = resident_kib();
        let expanded = result.as_ref().ok().map(count_strings).unwrap_or(0);
        assert!(
            result.is_err() && after.saturating_sub(before) < 32 * 1024,
            "{label} expanded a {source_bytes}-byte alias bomb (is_err={}, expanded_strings={expanded}, rss_growth_kib={})",
            result.is_err(),
            after.saturating_sub(before),
        );
    }

    fn reject_command(label: &str, file_name: &str, command: &str) {
        let dir = tempfile::tempdir().expect("temp dir");
        let document = alias_bomb(200, 10, 3);
        std::fs::write(dir.path().join(file_name), &document).expect("write bomb");
        assert_nu_rejects_alias_bomb(label, command, dir.path(), document.len());
    }

    #[test]
    #[cfg(feature = "os")]
    fn yaml_alias_expansion_from_yaml_command_is_rejected() {
        reject_command("from yaml", "bomb.yaml", "open --raw bomb.yaml | from yaml");
    }

    #[test]
    #[cfg(feature = "os")]
    fn yaml_alias_expansion_from_yml_command_is_rejected() {
        reject_command("from yml", "bomb.yaml", "open --raw bomb.yaml | from yml");
    }

    #[test]
    #[cfg(feature = "os")]
    fn yaml_alias_expansion_open_yaml_is_rejected() {
        reject_command("open yaml", "bomb.yaml", "open bomb.yaml");
    }

    #[test]
    #[cfg(feature = "os")]
    fn yaml_alias_expansion_open_yml_is_rejected() {
        reject_command("open yml", "bomb.yml", "open bomb.yml");
    }

    #[test]
    #[cfg(feature = "os")]
    fn yaml_alias_expansion_open_uppercase_yaml_is_rejected() {
        reject_command("open YAML", "bomb.YAML", "open bomb.YAML");
    }

    #[test]
    #[cfg(feature = "os")]
    fn yaml_alias_expansion_open_uppercase_yml_is_rejected() {
        reject_command("open YML", "bomb.YML", "open bomb.YML");
    }

    #[test]
    #[cfg(feature = "os")]
    fn yaml_alias_expansion_open_raw_keeps_unparsed_bytes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let document = alias_bomb(200, 10, 3);
        std::fs::write(dir.path().join("bomb.yaml"), &document).expect("write bomb");
        let mut engine_state = engine_with_yaml_commands();
        let before = resident_kib();
        let result = eval_nu("open --raw bomb.yaml", dir.path(), &mut engine_state);
        let after = resident_kib();
        let value = result.expect("open --raw must return the unparsed file");
        let text = value
            .as_str()
            .expect("open --raw of a yaml file should be text");
        assert!(
            text.contains("&a") && text.contains("*n2"),
            "open --raw dropped alias markers"
        );
        assert!(
            text.len() + 8 >= document.len() && text.len() <= document.len() + 8,
            "open --raw length {} did not match source {}",
            text.len(),
            document.len()
        );
        assert!(
            after.saturating_sub(before) < 32 * 1024,
            "open --raw expanded aliases (rss_growth_kib={})",
            after.saturating_sub(before)
        );
        assert_eq!(count_strings(&value), 1);
    }
}
