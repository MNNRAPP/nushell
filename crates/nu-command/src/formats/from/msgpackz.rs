use std::io::Cursor;

use nu_engine::command_prelude::*;

use super::msgpack::{Opts, read_msgpack};

const BUFFER_SIZE: usize = 65536;

#[derive(Clone)]
pub struct FromMsgpackz;

impl Command for FromMsgpackz {
    fn name(&self) -> &str {
        "from msgpackz"
    }

    fn signature(&self) -> Signature {
        Signature::build(self.name())
            .input_output_type(Type::Binary, Type::Any)
            .switch("objects", "Read multiple objects from input", None)
            .category(Category::Formats)
    }

    fn description(&self) -> &str {
        "Convert brotli-compressed MessagePack data into Nu values."
    }

    fn extra_description(&self) -> &str {
        "This is the format used by the plugin registry file ($nu.plugin-path)."
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let span = input.span().unwrap_or(call.head);
        let objects = call.has_flag(engine_state, stack, "objects")?;
        let opts = Opts {
            span,
            objects,
            signals: engine_state.signals().clone(),
        };
        let metadata = input.metadata().map(|md| md.with_content_type(None));
        let out = match input {
            // Deserialize from a byte buffer
            PipelineData::Value(Value::Binary { val: bytes, .. }, _) => {
                let reader = brotli::Decompressor::new(Cursor::new(bytes), BUFFER_SIZE);
                read_msgpack(reader, opts)
            }
            // Deserialize from a raw stream directly without having to collect it
            PipelineData::ByteStream(stream, ..) => {
                let span = stream.span();
                if let Some(reader) = stream.reader() {
                    let reader = brotli::Decompressor::new(reader, BUFFER_SIZE);
                    read_msgpack(reader, opts)
                } else {
                    Err(ShellError::PipelineMismatch {
                        exp_input_type: "binary or byte stream".into(),
                        dst_span: call.head,
                        src_span: span,
                    })
                }
            }
            _ => Err(ShellError::PipelineMismatch {
                exp_input_type: "binary or byte stream".into(),
                dst_span: call.head,
                src_span: span,
            }),
        };
        out.map(|pd| pd.set_metadata(metadata))
    }
}

#[cfg(test)]
mod tests {
    use super::super::msgpack::{FromMsgpack, Opts, read_msgpack};
    use super::FromMsgpackz;
    use nu_engine::command_prelude::*;
    use nu_protocol::Signals;
    use std::io::{Cursor, Write};

    /// Decompressed MessagePack, and any bin/str length it declares, must stay at or below this.
    /// `from msgpack`, `from msgpackz`, and the plugin registry reader share the bug; the registry
    /// tests live in `nu-protocol` and must keep this same ceiling and error text.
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

    fn msgpack_str(text: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(5 + text.len());
        raw.push(0xdb); // str32
        raw.extend(
            u32::try_from(text.len())
                .expect("length fits str32")
                .to_be_bytes(),
        );
        raw.extend_from_slice(text);
        raw
    }

    fn msgpack_bin32_header(len: u32) -> Vec<u8> {
        let mut raw = vec![0xc6]; // bin32
        raw.extend(len.to_be_bytes());
        raw
    }

    fn oversized_text() -> Vec<u8> {
        vec![b'a'; MAX_DECOMPRESSED_BYTES + 1]
    }

    fn error_text(err: &ShellError) -> String {
        format!("{err}\n{err:?}")
    }

    fn assert_limit(err: &ShellError) {
        let text = error_text(err);
        assert!(
            text.contains(LIMIT_ERROR),
            "expected `{LIMIT_ERROR}` before the declared buffer is allocated, got {text}"
        );
    }

    fn run_msgpackz(input: PipelineData) -> Result<PipelineData, ShellError> {
        let engine_state = EngineState::new();
        let mut stack = Stack::new();
        let call = Call::new(Span::test_data());
        FromMsgpackz.run(&engine_state, &mut stack, &call, input)
    }

    fn binary_input(bytes: Vec<u8>) -> PipelineData {
        PipelineData::value(Value::binary(bytes, Span::test_data()), None)
    }

    fn stream_input(bytes: Vec<u8>) -> PipelineData {
        let stream = ByteStream::from_iter(
            vec![bytes],
            Span::test_data(),
            Signals::empty(),
            ByteStreamType::Binary,
        );
        PipelineData::byte_stream(stream, None)
    }

    fn assert_msgpackz_rejected(input: PipelineData) {
        match run_msgpackz(input) {
            Ok(_) => panic!("oversized MessagePack was accepted"),
            Err(err) => assert_limit(&err),
        }
    }

    #[test]
    fn from_msgpackz_accepts_small_value() {
        let compressed = brotli_wrap(&msgpack_str(b"ok"));
        let value = run_msgpackz(binary_input(compressed))
            .expect("small msgpackz")
            .into_value(Span::test_data())
            .expect("value");
        assert_eq!(value.as_str().expect("string"), "ok");
    }

    #[test]
    fn from_msgpackz_rejects_expanded_string_over_limit() {
        let raw = msgpack_str(&oversized_text());
        let compressed = brotli_wrap(&raw);
        assert!(
            compressed.len() < 4096,
            "fixture should be a small brotli stream, got {} bytes",
            compressed.len()
        );
        assert_msgpackz_rejected(binary_input(compressed));
    }

    #[test]
    fn from_msgpackz_stream_rejects_expanded_string_over_limit() {
        let compressed = brotli_wrap(&msgpack_str(&oversized_text()));
        assert_msgpackz_rejected(stream_input(compressed));
    }

    #[test]
    fn from_msgpackz_objects_rejects_expanded_string_over_limit() {
        let compressed = brotli_wrap(&msgpack_str(&oversized_text()));
        let reader = brotli::Decompressor::new(Cursor::new(compressed), 65536);
        let pipeline = read_msgpack(
            reader,
            Opts {
                span: Span::test_data(),
                objects: true,
                signals: Signals::empty(),
            },
        )
        .expect("objects mode returns a stream");
        let mut values = pipeline.into_iter();
        let value = values.next().expect("one value");
        assert!(
            value.is_error(),
            "objects mode accepted an oversized string"
        );
        let text = format!("{value:?}");
        assert!(
            text.contains(LIMIT_ERROR),
            "expected `{LIMIT_ERROR}`, got {text}"
        );
        assert!(values.next().is_none());
    }

    #[test]
    fn from_msgpackz_rejects_declared_bin_length_over_limit() {
        // Header only: the declared length is over the ceiling, but the brotli stream is a few
        // bytes. Rejection has to happen before `vec![0; len]`.
        let compressed = brotli_wrap(&msgpack_bin32_header(
            u32::try_from(MAX_DECOMPRESSED_BYTES + 1).expect("fits u32"),
        ));
        assert!(
            compressed.len() < 64,
            "header fixture grew: {}",
            compressed.len()
        );
        assert_msgpackz_rejected(binary_input(compressed));
    }

    #[test]
    fn from_msgpack_rejects_declared_bin_length_over_limit() {
        let raw =
            msgpack_bin32_header(u32::try_from(MAX_DECOMPRESSED_BYTES + 1).expect("fits u32"));
        let engine_state = EngineState::new();
        let mut stack = Stack::new();
        let call = Call::new(Span::test_data());
        let result = FromMsgpack.run(&engine_state, &mut stack, &call, binary_input(raw));
        match result {
            Ok(_) => panic!("oversized MessagePack bin was accepted"),
            Err(err) => assert_limit(&err),
        }
    }
}
