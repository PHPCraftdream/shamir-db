//! Typed HTTP/1 request fixture encoder. Header lines, Content-Length,
//! chunk sizes and trailers are derived from the model; no raw request
//! literals from other tests are copied.

use crate::framing::scanner::Framing;

/// Body shapes supported by the fixture encoder.
pub(crate) enum Body {
    /// Fixed-length body; Content-Length is derived from the bytes.
    Fixed(Vec<u8>),
    /// Chunked body; chunk sizes and the terminating trailer block are
    /// derived from the chunk payloads and trailer fields.
    Chunked {
        /// Payload of each chunk, in order.
        chunks: Vec<Vec<u8>>,
        /// Trailer fields emitted before the final empty line.
        trailers: Vec<(String, String)>,
    },
}

/// Typed HTTP/1 request model: method, target, extra headers and body.
pub(crate) struct RequestModel {
    /// Request method (token-safe ASCII).
    pub(crate) method: String,
    /// Request target (no spaces or control bytes).
    pub(crate) target: String,
    /// Extra header fields, excluding the derived framing headers.
    pub(crate) headers: Vec<(String, String)>,
    /// Body shape; determines Content-Length vs Transfer-Encoding.
    pub(crate) body: Body,
}

impl RequestModel {
    /// Builds a fixed-body request with an application/msgpack content type.
    pub(crate) fn fixed(method: &str, target: &str, body: &[u8]) -> Self {
        Self {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: vec![(
                String::from("Content-Type"),
                String::from("application/msgpack"),
            )],
            body: Body::Fixed(body.to_vec()),
        }
    }

    /// Builds a chunked request with the given chunks and trailers.
    pub(crate) fn chunked(
        method: &str,
        target: &str,
        chunks: &[&[u8]],
        trailers: &[(String, String)],
    ) -> Self {
        Self {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: vec![(
                String::from("Content-Type"),
                String::from("application/msgpack"),
            )],
            body: Body::Chunked {
                chunks: chunks.iter().map(|chunk| chunk.to_vec()).collect(),
                trailers: trailers.to_vec(),
            },
        }
    }

    /// The declared body length the encoder will put on the wire.
    pub(crate) fn declared_length(&self) -> Option<u64> {
        match &self.body {
            Body::Fixed(bytes) => Some(bytes.len() as u64),
            Body::Chunked { .. } => None,
        }
    }

    /// The exact body bytes a compliant parser must hand to the application.
    pub(crate) fn expected_body(&self) -> Vec<u8> {
        match &self.body {
            Body::Fixed(bytes) => bytes.clone(),
            Body::Chunked { chunks, .. } => chunks.concat(),
        }
    }

    /// Encodes the model onto the wire; deterministic for a given model.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut wire = Vec::new();
        wire.extend_from_slice(self.method.as_bytes());
        wire.push(b' ');
        wire.extend_from_slice(self.target.as_bytes());
        wire.extend_from_slice(b" HTTP/1.1\r\n");
        // Derived Host header: hyper's HTTP/1 server rejects HTTP/1.1
        // requests without one, so every fixture carries this fixed value.
        wire.extend_from_slice(b"Host: shamir.test\r\n");
        for (name, value) in &self.headers {
            wire.extend_from_slice(name.as_bytes());
            wire.extend_from_slice(b": ");
            wire.extend_from_slice(value.as_bytes());
            wire.extend_from_slice(b"\r\n");
        }
        match &self.body {
            Body::Fixed(bytes) => {
                wire.extend_from_slice(b"Content-Length: ");
                wire.extend_from_slice(bytes.len().to_string().as_bytes());
                wire.extend_from_slice(b"\r\n\r\n");
                wire.extend_from_slice(bytes);
            }
            Body::Chunked { chunks, trailers } => {
                wire.extend_from_slice(b"Transfer-Encoding: chunked\r\n\r\n");
                // Protocol-correct chunked grammar (RFC 9112 §7.1): data
                // chunks, then the zero chunk, then the trailer section,
                // then the final CRLF; Hyper requires this order.
                for chunk in chunks {
                    wire.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                    wire.extend_from_slice(chunk);
                    wire.extend_from_slice(b"\r\n");
                }
                wire.extend_from_slice(b"0\r\n");
                for (name, value) in trailers {
                    wire.extend_from_slice(name.as_bytes());
                    wire.extend_from_slice(b": ");
                    wire.extend_from_slice(value.as_bytes());
                    wire.extend_from_slice(b"\r\n");
                }
                wire.extend_from_slice(b"\r\n");
            }
        }
        wire
    }
}

/// Byte spans of one header field line: `(name_start, name_end,
/// value_start, value_end)` as offsets into the request.
type FieldSpan = (usize, usize, usize, usize);

/// Parses the actual CRLF-delimited head of an encoded request: the request
/// line is skipped, and every header field line is split at its first colon
/// into a name span and a trimmed value span. Returns `None` when the head
/// terminator or any CRLF line structure is missing. Lookup is done on the
/// parsed field names, never by searching raw marker substrings.
fn head_field_spans(request: &[u8]) -> Option<Vec<FieldSpan>> {
    let head_end = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")?;
    let mut spans = Vec::new();
    // Line ends accept CRLF or, deliberately, a bare LF so the documented
    // Hyper-bare-LF acceptance discrepancy stays decodable for the
    // decoded-value oracle; canonical fixtures are pure CRLF either way.
    let mut cursor = request.iter().position(|byte| *byte == b'\n')? + 1;
    while cursor < head_end {
        // The window includes the CRLF that ends the last header line.
        let newline = cursor
            + request[cursor..head_end + 2]
                .iter()
                .position(|byte| *byte == b'\n')?;
        let line_end = if newline > cursor && request[newline - 1] == b'\r' {
            newline - 1
        } else {
            newline
        };
        let line = &request[cursor..line_end];
        let colon = line.iter().position(|byte| *byte == b':')?;
        let mut value_start = colon + 1;
        while value_start < line.len() && (line[value_start] == b' ' || line[value_start] == b'\t')
        {
            value_start += 1;
        }
        let mut value_end = line.len();
        while value_end > value_start
            && (line[value_end - 1] == b' ' || line[value_end - 1] == b'\t')
        {
            value_end -= 1;
        }
        spans.push((
            cursor,
            cursor + colon,
            cursor + value_start,
            cursor + value_end,
        ));
        cursor = newline + 1;
    }
    Some(spans)
}

/// Reads the value of the first case-insensitively matching field name in
/// the actual parsed head, as lossy UTF-8 of its on-wire value span.
pub(crate) fn header_value(request: &[u8], name: &[u8]) -> Option<String> {
    head_field_spans(request)?.into_iter().find_map(|field| {
        let (name_start, name_end, value_start, value_end) = field;
        request[name_start..name_end]
            .eq_ignore_ascii_case(name)
            .then(|| String::from_utf8_lossy(&request[value_start..value_end]).into_owned())
    })
}

/// Locates the actual case-insensitive `Content-Length` field in the parsed
/// head and returns the byte span of its value on the wire.
fn content_length_value_span(request: &[u8]) -> Option<(usize, usize)> {
    head_field_spans(request)?.into_iter().find_map(|field| {
        let (name_start, name_end, value_start, value_end) = field;
        let name = &request[name_start..name_end];
        name.eq_ignore_ascii_case(b"Content-Length")
            .then_some((value_start, value_end))
    })
}

/// Reads the Content-Length value from the actual CRLF-parsed field of an
/// encoded request head; mutations are re-written from this actual value.
pub(crate) fn read_content_length(request: &[u8]) -> Option<u64> {
    let (value_start, value_end) = content_length_value_span(request)?;
    std::str::from_utf8(&request[value_start..value_end])
        .ok()?
        .parse::<u64>()
        .ok()
}

/// Re-writes the value span of the actual parsed Content-Length field with
/// `value`, keeping the rest of the wire bytes intact.
pub(crate) fn rewrite_content_length(request: &[u8], value: &str) -> Vec<u8> {
    let (value_start, value_end) =
        content_length_value_span(request).expect("fixture carries a parsed Content-Length field");
    let mut rewritten = Vec::with_capacity(request.len() + value.len());
    rewritten.extend_from_slice(&request[..value_start]);
    rewritten.extend_from_slice(value.as_bytes());
    rewritten.extend_from_slice(&request[value_end..]);
    rewritten
}

/// Number of header field lines in the actual parsed head (the request
/// line is not counted). Used to derive the header-count cap cases from
/// encoder-produced head lines; no count is claimed to exist on the wire.
pub(crate) fn head_field_count(request: &[u8]) -> usize {
    head_field_spans(request)
        .expect("fixture head parses into CRLF field lines")
        .len()
}

/// Byte span of the first body chunk-size line (value plus its CRLF),
/// derived from the actual head boundary of an encoded chunked request.
pub(crate) fn first_chunk_size_line_span(request: &[u8]) -> (usize, usize) {
    let head_end = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("fixture head terminator");
    let start = head_end + 4;
    let end = request[start..]
        .windows(2)
        .position(|window| window == b"\r\n")
        .expect("chunk-size line CRLF")
        + start
        + 2;
    (start, end)
}

/// Parses the declared framing independently from the actual encoded head,
/// feeding the parsed head-field spans so absent headers are distinguished
/// from malformed ones. Returns:
/// - `None` when the head does not parse into CRLF field lines (malformed);
/// - `Some(None)` when the head parses but the framing is unclassifiable
///   (for example an unparseable `Content-Length` value);
/// - `Some(Some(Framing::Chunked))` for a chunked declaration (chunked wins
///   over any Content-Length, matching RFC 9112 message-body rules);
/// - `Some(Some(Framing::Fixed(length)))` for a parseable Content-Length;
/// - `Some(Some(Framing::Fixed(0)))` when neither Content-Length nor
///   Transfer-Encoding is present: an HTTP/1 request with no framing
///   declaration has an empty body, the same `Fixed(0)` the scanner
///   reports (scanner.rs:175).
pub(crate) fn parsed_framing(request: &[u8]) -> Option<Option<Framing>> {
    let spans = head_field_spans(request)?;
    let mut content_length = None;
    let mut chunked = false;
    let mut unparseable = false;
    for (name_start, name_end, value_start, value_end) in spans {
        let name = &request[name_start..name_end];
        let value = match std::str::from_utf8(&request[value_start..value_end]) {
            Ok(value) => value,
            Err(_) => {
                unparseable = true;
                continue;
            }
        };
        if name.eq_ignore_ascii_case(b"Content-Length") {
            match value.parse::<u64>() {
                Ok(parsed) => content_length = content_length.or(Some(parsed)),
                Err(_) => unparseable = true,
            }
        } else if name.eq_ignore_ascii_case(b"Transfer-Encoding") {
            chunked |= value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("chunked"));
        }
    }
    if chunked {
        Some(Some(Framing::Chunked))
    } else if let Some(length) = content_length {
        Some(Some(Framing::Fixed(length)))
    } else if unparseable {
        Some(None)
    } else {
        Some(Some(Framing::Fixed(0)))
    }
}

/// Canonical wire bytes of the fixed-body control seed, built independently
/// of [`RequestModel::encode`] so the control asserts canonical form.
pub(crate) const FIXED_CONTROL_CANONICAL_BYTES: &[u8] = b"POST /shamir/v1/ping HTTP/1.1\r\nHost: shamir.test\r\nContent-Type: application/msgpack\r\nContent-Length: 5\r\n\r\nhello";

/// Head (no body) of the chunked two-chunk control seed, built independently
/// so the control asserts canonical form.
pub(crate) const CHUNKED_TWO_CHUNK_CONTROL_HEAD: &str = "POST /shamir/v1/ping HTTP/1.1\r\nHost: shamir.test\r\nContent-Type: application/msgpack\r\nTransfer-Encoding: chunked\r\n\r\n";
