use lsp_types::{Hover, HoverContents, HoverParams, MarkupContent, MarkupKind};
use nu_protocol::{PositionalArg, engine::Command};
use std::borrow::Cow;

use crate::{
    Id, LanguageServer,
    signature::{display_flag, doc_for_arg, get_signature_label},
};

impl LanguageServer {
    pub(crate) fn get_decl_description(decl: &dyn Command, skip_description: bool) -> String {
        let mut description = String::new();

        if !skip_description {
            // First description
            description.push_str(&format!("{}\n", decl.description().replace('\r', "")));

            // Additional description
            if !decl.extra_description().is_empty() {
                description.push_str(&format!("\n{}\n", decl.extra_description()));
            }
        }
        // Usage
        description.push_str("---\n### Usage \n```nu\n");
        let signature = decl.signature();
        description.push_str(&get_signature_label(&signature, true));
        description.push_str("\n```\n");

        // Flags
        if !signature.named.is_empty() {
            description.push_str("\n### Flags\n\n");
            let mut first = true;
            for named in signature.named {
                if first {
                    first = false;
                } else {
                    description.push('\n');
                }
                description.push_str("  ");
                description.push_str(&display_flag(&named, true));
                description.push_str(&doc_for_arg(
                    named.arg,
                    named.desc,
                    named.default_value,
                    false,
                ));
                description.push('\n');
            }
            description.push('\n');
        }

        // Parameters
        if !signature.required_positional.is_empty()
            || !signature.optional_positional.is_empty()
            || signature.rest_positional.is_some()
        {
            description.push_str("\n### Parameters\n\n");
            let mut first = true;
            let mut write_arg = |arg: PositionalArg, optional: bool| {
                if first {
                    first = false;
                } else {
                    description.push('\n');
                }
                description.push_str(&format!("  `{}`", arg.name));
                description.push_str(&doc_for_arg(
                    Some(arg.shape),
                    arg.desc,
                    arg.default_value,
                    optional,
                ));
                description.push('\n');
            };
            for required_arg in signature.required_positional {
                write_arg(required_arg, false);
            }
            for optional_arg in signature.optional_positional {
                write_arg(optional_arg, true);
            }
            if let Some(arg) = signature.rest_positional {
                if !first {
                    description.push('\n');
                }
                description.push_str(&format!(" `...{}`", arg.name));
                description.push_str(&doc_for_arg(
                    Some(arg.shape),
                    arg.desc,
                    arg.default_value,
                    false,
                ));
                description.push('\n');
            }
            description.push('\n');
        }

        // Input/output types
        if !signature.input_output_types.is_empty() {
            description.push_str("\n### Input/output types\n");
            description.push_str("\n```nu\n");
            for input_output in &signature.input_output_types {
                description.push_str(&format!(" {} | {}\n", input_output.0, input_output.1));
            }
            description.push_str("\n```\n");
        }

        // Examples
        if !decl.examples().is_empty() {
            description.push_str("### Example(s)\n");
            for example in decl.examples() {
                description.push_str(&format!(
                    "  {}\n```nu\n  {}\n```\n",
                    example.description, example.example
                ));
            }
        }
        description
    }

    pub(crate) fn hover(&mut self, params: &HoverParams) -> Option<Hover> {
        let path_uri = &params.text_document_position_params.text_document.uri;
        let mut engine_state = self.new_engine_state(Some(path_uri));
        let (working_set, id, _, _) = self
            .parse_and_find(
                &mut engine_state,
                path_uri,
                params.text_document_position_params.position,
            )
            .ok()?;

        let markdown_hover = |content: String| {
            Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: content,
                }),
                // TODO
                range: None,
            })
        };

        match id {
            Id::Variable(var_id, _) => {
                let var = working_set.get_variable(var_id);
                let value = var
                    .const_val
                    .clone()
                    .and_then(|v| v.coerce_into_string().ok())
                    .unwrap_or(String::from(if var.mutable {
                        "mutable"
                    } else {
                        "immutable"
                    }));
                let contents = format!("```\n{}\n``` \n---\n{}", var.ty, value);
                markdown_hover(contents)
            }
            Id::CellPath(var_id, cell_path) => {
                let var = working_set.get_variable(var_id);
                markdown_hover(
                    var.const_val
                        .as_ref()
                        .and_then(|val| val.follow_cell_path(&cell_path).ok())
                        .map(|val| {
                            let ty = val.get_type();
                            if let Ok(s) = val.coerce_str() {
                                format!("```\n{ty}\n```\n---\n{s}")
                            } else {
                                format!("```\n{ty}\n```")
                            }
                        })
                        .unwrap_or("`unknown`".into()),
                )
            }
            Id::Declaration(decl_id) => markdown_hover(Self::get_decl_description(
                working_set.get_decl(decl_id),
                false,
            )),
            Id::Module(module_id, _) => {
                let description = working_set
                    .get_module_comments(module_id)?
                    .iter()
                    .map(|sp| String::from_utf8_lossy(working_set.get_span_contents(*sp)).into())
                    .collect::<Vec<String>>()
                    .join("\n");
                markdown_hover(description)
            }
            Id::Value(t) => markdown_hover(format!("`{t}`")),
            Id::External(cmd) => {
                fn fix_manpage_ascii_shenanigans(text: &str) -> Cow<'_, str> {
                    if cfg!(windows) {
                        Cow::Borrowed(text)
                    } else {
                        let re =
                            fancy_regex::Regex::new(r".\x08").expect("regular expression error");
                        re.replace_all(text, "")
                    }
                }
                let command_output = if cfg!(windows) {
                    std::process::Command::new("powershell.exe")
                        .args(["-NoProfile", "-Command", "help", &cmd])
                        .output()
                } else {
                    std::process::Command::new("man").arg(&cmd).output()
                };
                let manpage_str = match command_output {
                    Ok(output) => nu_utils::strip_ansi_likely(
                        fix_manpage_ascii_shenanigans(
                            String::from_utf8_lossy(&output.stdout).as_ref(),
                        )
                        .as_ref(),
                    )
                    .to_string(),
                    Err(_) => format!("No command help found for {}", &cmd),
                };
                markdown_hover(manpage_str)
            }
        }
    }
}

#[cfg(test)]
mod hover_tests {
    use crate::{
        path_to_uri,
        tests::{
            initialize_language_server, open_unchecked, result_from_message, send_hover_request,
        },
    };
    use assert_json_diff::assert_json_eq;
    use nu_test_support::fs::fixtures;
    use rstest::rstest;

    #[rstest]
    #[case::variable("var.nu", (2, 0), "```\ntable\n``` \n---\nimmutable")]
    #[case::custom_command(
        "command.nu", (3, 0),
        "Renders some greeting message\n---\n### Usage \n```nu\n  hello {flags}\n```\n\n### Flags\n\n  `-h`, `--help` - Display the help message for this command\n\n"
    )]
    #[case::custom_in_custom(
        "command.nu", (9, 7),
        "\n---\n### Usage \n```nu\n  bar {flags}\n```\n\n### Flags\n\n  `-h`, `--help` - Display the help message for this command\n\n"
    )]
    #[case::str_join(
        "command.nu", (5, 8),
        "Concatenate multiple strings into a single string, with an optional separator between each.\n---\n### Usage \n```nu\n  str join {flags} (separator)\n```\n\n### Flags\n\n  `-h`, `--help` - Display the help message for this command\n\n\n### Parameters\n\n  `separator`: `<string>` - Optional separator to use when creating string. (optional)\n\n\n### Input/output types\n\n```nu\n list<any> | string\n string | string\n\n```\n### Example(s)\n  Create a string from input\n```nu\n  ['nu', 'shell'] | str join\n```\n  Create a string from input with a separator\n```nu\n  ['nu', 'shell'] | str join '-'\n```\n"
    )]
    #[case::cell_path1("use.nu", (2, 3), "```\nlist<any>\n```")]
    #[case::cell_path2("use.nu", (2, 7), "```\nrecord<bar: int>\n```")]
    #[case::cell_path3("use.nu", (2, 11), "```\nint\n```\n---\n2")]
    fn hover_single_request(
        #[case] filename: &str,
        #[case] cursor: (u32, u32),
        #[case] expected: &str,
    ) {
        let (client_connection, _recv) = initialize_language_server(None, None);

        let mut script = fixtures();
        script.push("lsp/hover");
        script.push(filename);
        let script = path_to_uri(&script);

        open_unchecked(&client_connection, script.clone());
        let (line, character) = cursor;
        let resp = send_hover_request(&client_connection, script, line, character);

        assert_json_eq!(
            result_from_message(resp)["contents"]["value"],
            serde_json::json!(expected)
        );
    }

    #[test]
    fn hover_on_external_command() {
        let (client_connection, _recv) = initialize_language_server(None, None);

        let mut script = fixtures();
        script.push("lsp/hover/command.nu");
        let script = path_to_uri(&script);

        open_unchecked(&client_connection, script.clone());
        let resp = send_hover_request(&client_connection, script, 6, 2);

        let hover_text = result_from_message(resp)["contents"]["value"].to_string();

        #[cfg(not(windows))]
        assert!(hover_text.contains("SLEEP"));
        #[cfg(windows)]
        assert!(hover_text.contains("Start-Sleep"));
    }

    #[rstest]
    #[case::use_record("hover/use.nu", (0, 19), "\"```\\nrecord<foo: list<any>>\\n``` \\n---\\nimmutable\"", true)]
    #[case::use_function("hover/use.nu", (0, 22), "\"\\n---\\n### Usage \\n```nu\\n  foo {flags}\\n```\\n\\n### Flags", true)]
    #[case::cell_path("workspace/baz.nu", (8, 42), "\"```\\nstring\\n```\\n---\\nconst value\"", false)]
    #[case::module_first("workspace/foo.nu", (15, 15), "\"# cmt\"", false)]
    #[case::module_second("workspace/foo.nu", (17, 27), "\"# sub cmt\"", false)]
    #[case::module_third("workspace/foo.nu", (19, 33), "\"# sub sub cmt\"", false)]
    fn hover_on_exportable(
        #[case] filename: &str,
        #[case] cursor: (u32, u32),
        #[case] expected_prefix: &str,
        #[case] use_config: bool,
    ) {
        let mut script = fixtures();
        script.push("lsp");
        script.push(filename);
        let script_uri = path_to_uri(&script);

        let config = format!("use {}", script.to_str().unwrap());
        let (client_connection, _recv) =
            initialize_language_server(use_config.then_some(&config), None);

        open_unchecked(&client_connection, script_uri.clone());
        let (line, character) = cursor;
        let resp = send_hover_request(&client_connection, script_uri, line, character);
        let result = result_from_message(resp);

        let actual = result["contents"]["value"].to_string().replace("\\r", "");

        assert!(actual.starts_with(expected_prefix));
    }

    /// Hover must not treat an external command name as a help-script.
    ///
    /// A partly quoted name is one external command, and the characters that
    /// were inside the quotes are kept. On Windows, hover appends that name to
    /// `powershell.exe -Command`, which joins every following argument into one
    /// script. These assertions fail until that name is passed as data and is
    /// not forwarded to the platform help program unchanged.
    #[test]
    fn hover_partially_quoted_external_name_is_not_shell_text() {
        let root = std::env::temp_dir().join(format!("nu-lsp-hover-inject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let old_path = std::env::var_os("PATH").unwrap_or_default();
        let log = root.join("help-args");
        let mut path_dirs = std::env::split_paths(&old_path).collect::<Vec<_>>();
        path_dirs.insert(0, root.clone());
        let patched_path = std::env::join_paths(&path_dirs).expect("PATH join");
        // SAFETY: this test is single-threaded (`--test-threads=1`) and restores
        // PATH before returning. The language server reads PATH only when it
        // spawns the help program during the hover request below.
        unsafe {
            std::env::set_var("PATH", &patched_path);
        }
        let _restore_path = PathRestore(old_path);

        #[cfg(not(windows))]
        {
            let shim = format!(
                "#!/bin/sh\nprintf '%s' \"$1\" > '{}'\nexit 0\n",
                log.display()
            );
            let man = root.join("man");
            std::fs::write(&man, shim).unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&man).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&man, perms).unwrap();
        }

        let (client_connection, _recv) = initialize_language_server(None, None);
        let marker = root.join("marker.txt");
        // The semicolon is inside the quotes, so the lexer keeps one token and the
        // external-word parser concatenates it into the command name.
        let statement = format!(
            ";Set-Content -LiteralPath {} -Value pwned",
            marker.display()
        );
        let cases = [
            ("double-quote", format!("x\"{statement}\"")),
            ("single-quote", format!("x'{statement}'")),
            ("backtick", format!("x`{statement}`")),
        ];

        let mut failures = Vec::new();
        for (label, source) in cases {
            let _ = std::fs::remove_file(&log);
            let _ = std::fs::remove_file(&marker);
            let script = root.join(format!("{label}.nu"));
            std::fs::write(&script, &source).unwrap();
            let uri = path_to_uri(&script);
            open_unchecked(&client_connection, uri.clone());
            let _response = send_hover_request(&client_connection, uri, 0, 0);

            if marker.exists() {
                failures.push(format!(
                    "{label}: hover executed the external name while resolving help"
                ));
                continue;
            }

            #[cfg(not(windows))]
            if let Ok(forwarded) = std::fs::read_to_string(&log) {
                if help_name_is_shell_text(forwarded.trim()) {
                    let executed = powershell_help_argument_executes(forwarded.trim(), &marker);
                    failures.push(format!(
                        "{label}: hover passed {forwarded:?} to the help program; the Windows powershell -Command argument list executes it: {executed}"
                    ));
                }
            }
        }

        if windows_hover_appends_raw_external_name(include_str!("hover.rs")) {
            failures.push(
                "windows hover still appends the external name after powershell -Command help"
                    .to_string(),
            );
        }

        assert!(
            failures.is_empty(),
            "external hover help treats the command name as a script:\n{}",
            failures.join("\n")
        );
    }

    #[cfg(not(windows))]
    fn help_name_is_shell_text(name: &str) -> bool {
        name.contains(';')
            || name.contains('|')
            || name.contains('&')
            || name.contains('`')
            || name.contains('$')
            || name.contains('\n')
            || name.contains('\r')
            || name.starts_with('-')
    }

    /// True when `hover.rs` still builds `powershell -Command help <raw name>`.
    ///
    /// A fix passes the name as data: one `-Command` script that reads an
    /// environment variable, or a single-quoted literal whose embedded quotes
    /// were doubled. Concatenating the raw name into the script stays a failure.
    fn windows_hover_appends_raw_external_name(src: &str) -> bool {
        let Some(start) = src.find("Id::External(cmd)") else {
            return false;
        };
        let rest = &src[start..];
        let Some(end) = rest.find("markdown_hover(manpage_str)") else {
            return false;
        };
        let compact: String = rest[..end].chars().filter(|c| !c.is_whitespace()).collect();
        compact.contains("\"help\",&cmd")
            || compact.contains(".arg(\"help\").arg(&cmd)")
            || compact.contains("format!(\"help{")
            || compact.contains("format!(\"help{}\"")
    }

    /// Run the Windows hover argument list against PowerShell when it is installed.
    ///
    /// `powershell.exe -NoProfile -Command help <name>` joins `<name>` into the
    /// script. Returns whether that script created `marker`.
    #[cfg(not(windows))]
    fn powershell_help_argument_executes(name: &str, marker: &std::path::Path) -> bool {
        let Some(shell) = ["pwsh", "powershell", "powershell.exe"]
            .into_iter()
            .find(|candidate| {
                std::process::Command::new(candidate)
                    .arg("-NoProfile")
                    .arg("-Command")
                    .arg("$PSVersionTable.PSVersion.Major")
                    .output()
                    .map(|output| output.status.success())
                    .unwrap_or(false)
            })
        else {
            return false;
        };
        let _ = std::process::Command::new(shell)
            .args(["-NoProfile", "-Command", "help", name])
            .output();
        marker.exists()
    }

    struct PathRestore(std::ffi::OsString);

    impl Drop for PathRestore {
        fn drop(&mut self) {
            // SAFETY: paired with the set_var in the test that owns this guard.
            unsafe {
                std::env::set_var("PATH", &self.0);
            }
        }
    }
}
