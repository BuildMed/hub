//! The browser sees the challenge and state. Only the token endpoint gets the verifier.
use std::net::Ipv4Addr;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use url::{Url, form_urlencoded};

use super::SignInError;

const PORTS: &[u16] = &[47621, 47622, 47623];
const WINDOW: Duration = Duration::from_secs(30 * 60);
const IO_LIMIT: Duration = Duration::from_secs(3);

fn random() -> Result<String, SignInError> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| SignInError::Unavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(super) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()))
}

pub(super) struct Callback {
    pub code: Result<String, SignInError>,
    pub verifier: String,
    pub redirect: String,
    pub stream: TcpStream,
}

pub(super) async fn authorize(
    site: &Url,
    client_id: &str,
    open: impl FnOnce(&str) -> Result<(), SignInError>,
) -> Result<Callback, SignInError> {
    let listener = bind(PORTS).await?;
    let port = listener
        .local_addr()
        .map_err(|_| SignInError::PortsBusy)?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let verifier = random()?;
    let state = random()?;
    let mut url = site.clone();
    url.set_path("/hub/sign-in");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("response_type", "code")
        .append_pair("code_challenge", &challenge(&verifier))
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state)
        .append_pair("scope", "openid email profile");
    open(url.as_str())?;
    let (stream, code) = timeout(WINDOW, receive(listener, &state, port))
        .await
        .map_err(|_| SignInError::TimedOut)??;
    Ok(Callback {
        code,
        verifier,
        redirect,
        stream,
    })
}

async fn bind(ports: &[u16]) -> Result<TcpListener, SignInError> {
    for &port in ports {
        if let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            return Ok(listener);
        }
    }
    Err(SignInError::PortsBusy)
}

// Drop the listener as soon as one state-matched browser response arrives.
async fn receive(
    listener: TcpListener,
    state: &str,
    port: u16,
) -> Result<(TcpStream, Result<String, SignInError>), SignInError> {
    let host = format!("127.0.0.1:{port}");
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| SignInError::Unavailable)?;
        if let Ok(Some(answer)) = timeout(IO_LIMIT, request(&mut stream, state, &host)).await {
            return Ok((stream, answer));
        }
        let _ = timeout(
            IO_LIMIT,
            stream.write_all(
                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            ),
        )
        .await;
    }
}

async fn request(
    stream: &mut TcpStream,
    state: &str,
    host: &str,
) -> Option<Result<String, SignInError>> {
    let mut buf = [0; 16384];
    // Browsers can preconnect and leave a socket idle. Give a request
    // that has actually started the full header deadline.
    let mut used = timeout(Duration::from_millis(250), stream.read(&mut buf[..1]))
        .await
        .ok()?
        .ok()?;
    if used == 0 {
        return None;
    }
    loop {
        let n = stream.read(&mut buf[used..]).await.ok()?;
        if n == 0 {
            return None;
        }
        used += n;
        if buf[(used - n).saturating_sub(3)..used]
            .windows(4)
            .any(|w| w == b"\r\n\r\n")
        {
            break;
        }
    }
    parse(&buf[..used], state, host)
}

fn parse(bytes: &[u8], state: &str, host: &str) -> Option<Result<String, SignInError>> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut req = httparse::Request::new(&mut headers);
    if req.parse(bytes).ok()?.is_partial() || req.method != Some("GET") {
        return None;
    }
    let mut hosts = req
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("host"));
    if hosts.next()?.value != host.as_bytes() || hosts.next().is_some() {
        return None;
    }
    let query = req.path?.strip_prefix("/callback?")?;
    let mut matched = false;
    let mut result = None;
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        match name.as_ref() {
            "state" if !matched && bool::from(state.as_bytes().ct_eq(value.as_bytes())) => {
                matched = true
            }
            "code" if result.is_none() && !value.is_empty() => {
                result = Some(Ok(value.into_owned()))
            }
            "error" if result.is_none() && !value.is_empty() => {
                result = Some(Err(if value == "access_denied" {
                    SignInError::Cancelled
                } else {
                    SignInError::Rejected
                }));
            }
            "state" | "code" | "error" => return None,
            _ => {}
        }
    }
    if matched { result } else { None }
}

pub(super) async fn finish(site: &Url, mut stream: TcpStream, result: &Result<(), SignInError>) {
    let outcome = match result {
        Ok(()) => "signed-in",
        Err(SignInError::Cancelled) => "cancelled",
        Err(_) => "error",
    };
    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: {site}hub/done?result={outcome}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    let _ = timeout(IO_LIMIT, stream.write_all(response.as_bytes())).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_7636_appendix_b() {
        let verifier = ["dBjftJeZ4CVP-mB92K27", "uhbUJU1p1r_wW1gFWFOEjXk"].concat();
        assert_eq!(
            challenge(&verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(random().unwrap().len(), 43);
    }

    #[test]
    fn ignores_malformed_and_ambiguous_callbacks() {
        let host = "127.0.0.1:47621";
        let parse_line = |line: &str| {
            parse(
                format!("{line} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes(),
                "expected",
                host,
            )
        };
        for line in [
            "POST /callback?code=x&state=expected",
            "GET /other?code=x&state=expected",
            "GET /callback?code=x&state=wrong",
            "GET /callback?code=x",
            "GET /callback?code=&state=expected",
            "GET /callback?code=x&state=expected&state=expected",
            "GET /callback?state=expected&code=x&code=y",
            "GET /callback?state=expected&code=x&error=access_denied",
            "GET /callback?state=wrong&error=access_denied",
        ] {
            assert_eq!(parse_line(line), None);
        }
        assert_eq!(
            parse_line("GET /callback?error=access_denied&state=expected"),
            Some(Err(SignInError::Cancelled))
        );
        assert_eq!(
            parse_line("GET /callback?code=x%2By&state=expected"),
            Some(Ok("x+y".into()))
        );
        assert_eq!(
            parse(
                b"GET /callback?code=x&state=expected HTTP/1.1\r\nHost: elsewhere\r\n\r\n",
                "expected",
                host
            ),
            None
        );
    }

    #[tokio::test]
    async fn falls_back_only_to_registered_ports() {
        let busy = bind(&[0]).await.unwrap();
        let port = busy.local_addr().unwrap().port();
        assert!(matches!(bind(&[port]).await, Err(SignInError::PortsBusy)));
        let next = bind(&[port, 0]).await.unwrap().local_addr().unwrap();
        assert_eq!(next.ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(next.port(), port);
    }
}
