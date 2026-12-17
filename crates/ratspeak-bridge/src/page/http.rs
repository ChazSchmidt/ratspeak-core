//! Just enough HTTP/1.1: request heads in, whole responses out.

use crate::limits::{MAX_FORM_BODY, MAX_HEADERS, MAX_REQUEST};

/// The only methods the page answers; POST carries a page action's form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Head,
    Post,
}

/// The only body the page takes.
pub const FORM_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";

/// A parsed request head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request<'a> {
    pub method: Method,
    /// Origin-form: starts with `/`.
    pub target: &'a str,
    /// Absent when the head has none; a repeated `Host` is malformed.
    pub host: Option<&'a str>,
    /// Every `Origin` value, in order.
    pub origins: Vec<&'a str>,
    /// Every `Cookie` value, in order.
    pub cookies: Vec<&'a str>,
    /// A POST's `Content-Type`, as sent.
    pub content_type: Option<&'a str>,
    /// `Sec-Fetch-Site`, when the browser sends it.
    pub fetch_site: Option<&'a str>,
    /// Bytes of body after the head: zero but for a POST, which has at most [`MAX_FORM_BODY`].
    pub content_length: usize,
    /// Bytes of the head, its blank line included.
    pub head_len: usize,
}

impl Request<'_> {
    /// The whole request's length: the head and its body.
    pub fn total_len(&self) -> usize {
        self.head_len + self.content_length
    }

    /// The body, once all of it is in `bytes` (the bytes the head was parsed from).
    pub fn body<'b>(&self, bytes: &'b [u8]) -> Option<&'b [u8]> {
        bytes.get(self.head_len..self.total_len())
    }
}

/// Why a head was refused, and the status that says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// No blank line yet; read more.
    Incomplete,
    /// Larger than [`MAX_REQUEST`], or more than [`MAX_HEADERS`] lines: 431.
    TooLarge,
    /// 400.
    Malformed,
    /// Not GET, HEAD or POST: 405.
    Method,
    /// A body on GET or HEAD, a chunked one, or a form over [`MAX_FORM_BODY`]: 413.
    Body,
    /// A POST that is not a form: 415.
    MediaType,
}

impl ParseError {
    /// The response status; `None` for [`Incomplete`](Self::Incomplete).
    pub fn status(self) -> Option<u16> {
        match self {
            Self::Incomplete => None,
            Self::TooLarge => Some(431),
            Self::Malformed => Some(400),
            Self::Method => Some(405),
            Self::Body => Some(413),
            Self::MediaType => Some(415),
        }
    }
}

/// Parses the head at the start of `bytes`; the body, if any, is [`Request::body`].
pub fn parse_request(bytes: &[u8]) -> Result<Request<'_>, ParseError> {
    let window = &bytes[..bytes.len().min(MAX_REQUEST)];
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    let head_len = match parsed.parse(window) {
        Ok(httparse::Status::Complete(len)) => len,
        Ok(httparse::Status::Partial) if bytes.len() >= MAX_REQUEST => {
            return Err(ParseError::TooLarge);
        }
        Ok(httparse::Status::Partial) => return Err(ParseError::Incomplete),
        Err(httparse::Error::TooManyHeaders) => return Err(ParseError::TooLarge),
        Err(_) => return Err(ParseError::Malformed),
    };
    let method = match parsed.method {
        Some("GET") => Method::Get,
        Some("HEAD") => Method::Head,
        Some("POST") => Method::Post,
        _ => return Err(ParseError::Method),
    };
    let target = parsed.path.ok_or(ParseError::Malformed)?;
    if !target.starts_with('/') {
        return Err(ParseError::Malformed);
    }
    let (mut host, mut origins, mut cookies) = (None, Vec::new(), Vec::new());
    let (mut content_type, mut fetch_site, mut length) = (None, None, None);
    for header in parsed.headers.iter() {
        let text = || core::str::from_utf8(header.value).map_err(|_| ParseError::Malformed);
        let name = header.name;
        if name.eq_ignore_ascii_case("host") {
            once(&mut host, text()?.trim())?;
        } else if name.eq_ignore_ascii_case("origin") {
            origins.push(text()?.trim());
        } else if name.eq_ignore_ascii_case("cookie") {
            cookies.push(text()?);
        } else if name.eq_ignore_ascii_case("content-length") {
            once(&mut length, text()?.trim())?;
        } else if name.eq_ignore_ascii_case("content-type") {
            once(&mut content_type, text()?.trim())?;
        } else if name.eq_ignore_ascii_case("sec-fetch-site") {
            once(&mut fetch_site, text()?.trim())?;
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(ParseError::Body);
        }
    }
    let content_length = match (method, length) {
        (Method::Post, None) => return Err(ParseError::Malformed),
        (_, None) => 0,
        (_, Some(length)) if !length.bytes().all(|b| b.is_ascii_digit()) || length.is_empty() => {
            return Err(ParseError::Malformed);
        }
        (Method::Post, Some(length)) => match length.parse::<usize>() {
            Ok(length) if length <= MAX_FORM_BODY => length,
            _ => return Err(ParseError::Body),
        },
        (_, Some(length)) if length.bytes().all(|b| b == b'0') => 0,
        (_, Some(_)) => return Err(ParseError::Body),
    };
    if method == Method::Post {
        let form = content_type
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case(FORM_CONTENT_TYPE));
        if !form {
            return Err(ParseError::MediaType);
        }
        if head_len + content_length > MAX_REQUEST {
            return Err(ParseError::Body);
        }
    }
    Ok(Request {
        method,
        target,
        host,
        origins,
        cookies,
        content_type: if method == Method::Post {
            content_type
        } else {
            None
        },
        fetch_site,
        content_length,
        head_len,
    })
}

/// A header that may appear once.
fn once<'a>(slot: &mut Option<&'a str>, value: &'a str) -> Result<(), ParseError> {
    match slot.replace(value) {
        Some(_) => Err(ParseError::Malformed),
        None => Ok(()),
    }
}

/// Security headers on every response. `Referrer-Policy` is `same-origin`, not `no-referrer`: a
/// browser sends `Origin: null` on a form POST from a no-referrer page, which the page's own
/// buttons would then fail the origin check with.
const SECURITY_HEADERS: &str = "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'\r\n\
Cache-Control: no-store\r\n\
X-Content-Type-Options: nosniff\r\n\
X-Frame-Options: DENY\r\n\
Referrer-Policy: same-origin\r\n\
Connection: close\r\n";

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        303 => "See Other",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        421 => "Misdirected Request",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    }
}

/// A whole response: status line, the security headers, `extra`, then an HTML body (left out,
/// Content-Length kept, when `head_only`).
pub fn response(status: u16, extra: &[(&str, &str)], body: &str, head_only: bool) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {status} {}\r\n{SECURITY_HEADERS}", reason(status));
    for (name, value) in extra {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("Content-Type: text/html; charset=utf-8\r\n");
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut out = head.into_bytes();
    if !head_only {
        out.extend_from_slice(body.as_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_the_page_needs() {
        let head = b"GET /login?c=abc HTTP/1.1\r\nHost: [fdce:b51e:968f::1]\r\nOrigin: x\r\ncookie: a=1\r\nCookie: b=2\r\nAccept: */*\r\n\r\ntrailing";
        let request = parse_request(head).unwrap();
        assert_eq!(request.method, Method::Get);
        assert_eq!(request.target, "/login?c=abc");
        assert_eq!(request.host, Some("[fdce:b51e:968f::1]"));
        assert_eq!(request.origins, vec!["x"]);
        assert_eq!(request.cookies, vec!["a=1", "b=2"]);
        assert_eq!(request.head_len, head.len() - b"trailing".len());
        let head = parse_request(b"HEAD / HTTP/1.0\r\n\r\n").unwrap();
        assert_eq!((head.method, head.host), (Method::Head, None));
        assert!(parse_request(b"GET / HTTP/1.1\r\nContent-Length: 0\r\n\r\n").is_ok());
    }

    #[test]
    fn refusals() {
        assert_eq!(
            parse_request(b"GET / HTTP/1.1\r\nHost: a\r\n"),
            Err(ParseError::Incomplete)
        );
        assert_eq!(parse_request(b""), Err(ParseError::Incomplete));
        assert_eq!(
            parse_request(b"PUT / HTTP/1.1\r\n\r\n"),
            Err(ParseError::Method)
        );
        assert_eq!(
            parse_request(b"OPTIONS * HTTP/1.1\r\n\r\n"),
            Err(ParseError::Method)
        );
        assert_eq!(
            parse_request(b"GET http://x/ HTTP/1.1\r\n\r\n"),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_request(b"GET / HTTP/2.0\r\n\r\n"),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_request(b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n"),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_request(b"GET / HTTP/1.1\r\nHost: \xff\r\n\r\n"),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            parse_request(b"GET / HTTP/1.1\r\nContent-Length: 5\r\n\r\nhello"),
            Err(ParseError::Body)
        );
        assert_eq!(
            parse_request(b"GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
            Err(ParseError::Body)
        );
        assert_eq!(
            parse_request(b"\x00\x01\x02 junk\r\n\r\n"),
            Err(ParseError::Malformed)
        );

        let mut many = b"GET / HTTP/1.1\r\n".to_vec();
        for i in 0..=MAX_HEADERS {
            many.extend_from_slice(format!("X-{i}: y\r\n").as_bytes());
        }
        many.extend_from_slice(b"\r\n");
        assert_eq!(parse_request(&many), Err(ParseError::TooLarge));

        let mut long = b"GET / HTTP/1.1\r\nX: ".to_vec();
        long.resize(MAX_REQUEST, b'a');
        assert_eq!(parse_request(&long), Err(ParseError::TooLarge));
        long.truncate(MAX_REQUEST - 1);
        assert_eq!(parse_request(&long), Err(ParseError::Incomplete));
        long.truncate(MAX_REQUEST - 4);
        long.extend_from_slice(b"\r\n\r\n");
        assert_eq!(
            parse_request(&long).map(|r| r.head_len),
            Ok(MAX_REQUEST),
            "exactly the limit"
        );
        assert_eq!(ParseError::Incomplete.status(), None);
        assert_eq!(ParseError::Body.status(), Some(413));
    }

    #[test]
    fn posts_carry_a_small_form() {
        let form = b"POST /action HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded; charset=UTF-8\r\nContent-Length: 5\r\nSec-Fetch-Site: same-origin\r\n\r\na=b&t";
        let request = parse_request(form).unwrap();
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.fetch_site, Some("same-origin"));
        assert_eq!(request.content_length, 5);
        assert_eq!(request.body(form), Some(&b"a=b&t"[..]));
        assert_eq!(
            request.body(&form[..form.len() - 1]),
            None,
            "not all here yet"
        );
        assert_eq!(request.total_len(), form.len());

        let post = |headers: &str| {
            parse_request(format!("POST /action HTTP/1.1\r\n{headers}\r\n").as_bytes())
                .map(|r| r.content_length)
        };
        let ty = "Content-Type: application/x-www-form-urlencoded\r\n";
        assert_eq!(post(&format!("{ty}Content-Length: 1024\r\n")), Ok(1024));
        assert_eq!(
            post(&format!("{ty}Content-Length: 1025\r\n")),
            Err(ParseError::Body)
        );
        assert_eq!(
            post(&format!("{ty}Content-Length: 99999999999999999999999\r\n")),
            Err(ParseError::Body)
        );
        assert_eq!(post(ty), Err(ParseError::Malformed), "no length");
        assert_eq!(
            post(&format!("{ty}Content-Length: -1\r\n")),
            Err(ParseError::Malformed)
        );
        assert_eq!(
            post(&format!("{ty}Content-Length: 1\r\nContent-Length: 1\r\n")),
            Err(ParseError::Malformed)
        );
        assert_eq!(post("Content-Length: 3\r\n"), Err(ParseError::MediaType));
        assert_eq!(
            post("Content-Type: multipart/form-data; boundary=x\r\nContent-Length: 3\r\n"),
            Err(ParseError::MediaType)
        );
        assert_eq!(
            post("Content-Type: text/plain\r\nContent-Length: 3\r\n"),
            Err(ParseError::MediaType)
        );
        assert_eq!(
            post(&format!("{ty}Transfer-Encoding: chunked\r\n")),
            Err(ParseError::Body)
        );
        assert_eq!(
            post(&format!(
                "{ty}Content-Length: 1\r\nSec-Fetch-Site: a\r\nSec-Fetch-Site: b\r\n"
            )),
            Err(ParseError::Malformed)
        );
        let mut long = format!("POST / HTTP/1.1\r\n{ty}Content-Length: 1024\r\nX: ").into_bytes();
        long.resize(MAX_REQUEST - 1024 - 3, b'a');
        long.extend_from_slice(b"\r\n\r\n");
        assert_eq!(
            parse_request(&long).map(|r| r.content_length),
            Err(ParseError::Body),
            "the head and the form share one request's bound"
        );
        assert_eq!(ParseError::MediaType.status(), Some(415));
        // GET and HEAD keep refusing bodies, and say nothing of a content type.
        let get = parse_request(
            b"GET / HTTP/1.1\r\nContent-Type: text/plain\r\nContent-Length: 00\r\n\r\n",
        )
        .unwrap();
        assert_eq!((get.content_type, get.content_length), (None, 0));
    }

    #[test]
    fn responses_carry_headers_and_length() {
        let full =
            String::from_utf8(response(404, &[("Allow", "GET")], "<p>x</p>", false)).unwrap();
        assert!(full.starts_with("HTTP/1.1 404 Not Found\r\n"));
        assert!(full.contains("\r\nAllow: GET\r\n"));
        assert!(full.contains("\r\nContent-Length: 8\r\n\r\n<p>x</p>"));
        assert!(full.contains("Connection: close"));
        let head = String::from_utf8(response(404, &[], "<p>x</p>", true)).unwrap();
        assert!(head.ends_with("Content-Length: 8\r\n\r\n"));
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        let base = b"GET /login?c=x HTTP/1.1\r\nHost: [fdce:b51e:968f::1]:80\r\nCookie: rs_bridge=a\r\n\r\n";
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..20_000 {
            let mut bytes = base.to_vec();
            for _ in 0..(next() % 6 + 1) {
                let at = (next() as usize) % bytes.len();
                bytes[at] = next() as u8;
            }
            bytes.truncate((next() as usize) % (bytes.len() + 1));
            let _ = parse_request(&bytes);
        }
    }
}
