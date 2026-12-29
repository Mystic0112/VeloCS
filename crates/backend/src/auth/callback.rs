use std::{io, str, time::Duration};

use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Instant, timeout_at},
};
use zeroize::Zeroizing;

use super::AuthError;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HEADERS: usize = 8192;

pub(super) async fn receive(
    listener: TcpListener,
    redirect_path: &str,
    state: &str,
    deadline: Instant,
) -> Result<Zeroizing<String>, AuthError> {
    loop {
        if Instant::now() >= deadline {
            return Err(AuthError::TimedOut);
        }
        let (mut stream, _) = timeout_at(deadline, listener.accept())
            .await
            .map_err(|_| AuthError::TimedOut)?
            .map_err(AuthError::Loopback)?;
        let request_deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
        let Ok(Ok(result)) = timeout_at(
            request_deadline,
            read_callback(&mut stream, redirect_path, state),
        )
        .await
        else {
            continue;
        };
        let Some(result) = result else {
            let _ = timeout_at(
                request_deadline,
                respond(&mut stream, "400 Bad Request", "Invalid callback request."),
            )
            .await;
            continue;
        };

        drop(listener);
        let message = match result {
            Ok(_) => "Return to VeloCS to finish signing in.",
            Err(_) => "Sign-in cancelled. You can return to VeloCS.",
        };
        let _ = timeout_at(request_deadline, respond(&mut stream, "200 OK", message)).await;
        return result;
    }
}

type Callback = Option<Result<Zeroizing<String>, AuthError>>;

async fn read_callback(
    stream: &mut TcpStream,
    redirect_path: &str,
    state: &str,
) -> io::Result<Callback> {
    let mut bytes = Zeroizing::new(vec![0; MAX_HEADERS]);
    let mut received = 0;
    while let Some(tail) = bytes.get_mut(received..).filter(|tail| !tail.is_empty()) {
        let read = stream.read(tail).await?;
        if read == 0 {
            break;
        }
        received += read;
        if let Some(headers) = bytes.get(..received)
            && headers.windows(4).any(|part| part == b"\r\n\r\n")
        {
            return Ok(request_query(headers, redirect_path).and_then(|query| parse(query, state)));
        }
    }
    Ok(None)
}

fn request_query<'a>(headers: &'a [u8], redirect_path: &str) -> Option<&'a str> {
    let line = headers.split(|&byte| byte == b'\n').next()?;
    let line = str::from_utf8(line.strip_suffix(b"\r")?).ok()?;
    let mut fields = line.split(' ');
    let ("GET", target, "HTTP/1.0" | "HTTP/1.1", None) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next(),
    ) else {
        return None;
    };
    let (path, query) = target.split_once('?')?;
    (path == redirect_path
        && query
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'#'))
    .then_some(query)
}

fn parse(query: &str, expected: &str) -> Callback {
    let (mut state, mut code, mut error) = (None, None, None);
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let field = match decode_form_field(key).as_str() {
            "state" => &mut state,
            "code" => &mut code,
            "error" => &mut error,
            _ => continue,
        };
        if field.replace(decode_form_field(value)).is_some() {
            return None;
        }
    }
    match (&code, &error) {
        (Some(code), None) if !code.is_empty() => {}
        (None, Some(error)) if !error.is_empty() => {}
        _ => return None,
    }
    if !state.is_some_and(|value| bool::from(value.as_bytes().ct_eq(expected.as_bytes()))) {
        return Some(Err(AuthError::StateMismatch));
    }
    Some(match code {
        Some(code) => Ok(code),
        None => Err(AuthError::Denied),
    })
}

fn decode_form_field(field: &str) -> Zeroizing<String> {
    // Decode directly into a wipeable buffer. Form decoding may shrink the input.
    let mut decoded = Zeroizing::new(Vec::with_capacity(field.len()));
    let mut remaining = field.as_bytes();
    while let [byte, tail @ ..] = remaining {
        if let [b'%', high, low, rest @ ..] = remaining
            && let (Some(high), Some(low)) =
                ((*high as char).to_digit(16), (*low as char).to_digit(16))
        {
            decoded.push(((high << 4) | low) as u8);
            remaining = rest;
        } else {
            decoded.push(if *byte == b'+' { b' ' } else { *byte });
            remaining = tail;
        }
    }
    if let Ok(value) = str::from_utf8(&decoded) {
        return Zeroizing::new(value.to_owned());
    }
    // Lossy UTF-8 matches URL form parsing, with at most three bytes per input byte.
    let mut value = Zeroizing::new(String::with_capacity(decoded.len() * 3));
    for chunk in decoded.utf8_chunks() {
        value.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            value.push(char::REPLACEMENT_CHARACTER);
        }
    }
    value
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await
}

#[cfg(test)]
#[test]
fn callback_preserves_url_form_decoding() {
    for encoded in [
        "a+b%2Bc",
        "%00%F0%9F%98%80",
        "%FF%ED%A0%80",
        "%2%Q%",
        "'<>\"",
    ] {
        let query = format!("ignored=1&&st%61te=expected&co%64e={encoded}");
        let mut url = reqwest::Url::parse("http://127.0.0.1/callback").unwrap();
        url.set_query(Some(&query));
        let expected = url.query_pairs().find(|(key, _)| key == "code").unwrap().1;
        let code = parse(&query, "expected").unwrap().unwrap();
        assert_eq!(code.as_str(), expected);
    }
    assert!(parse("state=expected&code=one&co%64e=two", "expected").is_none());
}
