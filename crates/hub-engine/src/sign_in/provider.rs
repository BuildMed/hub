use std::time::Duration;

use reqwest::{
    Client, StatusCode, Url,
    header::{CONTENT_TYPE, HeaderValue},
};
use serde::Deserialize;
use url::form_urlencoded;

use super::SignInError;
use crate::net::{self, http_client};

/// The account site handles browser authentication for every provider.
pub trait SignIn: Send + Sync {
    fn client_id(&self) -> &str;
    fn exchange(
        &self,
        code: &str,
        verifier: &str,
        redirect: &str,
    ) -> impl Future<Output = Result<Tokens, SignInError>> + Send;
    fn refresh(
        &self,
        refresh_token: &str,
    ) -> impl Future<Output = Result<Tokens, SignInError>> + Send;
}

/// Neither token can be formatted or serialized through IPC.
#[derive(Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
    pub token_type: String,
}

pub struct Supabase {
    client: Client,
    endpoint: Url,
    key: HeaderValue,
    client_id: String,
}

impl Supabase {
    pub fn new(origin: &str, key: &str, client_id: &str) -> Result<Self, SignInError> {
        let mut endpoint = super::origin(origin)?;
        if key.trim().is_empty() || client_id.trim().is_empty() {
            return Err(SignInError::NotConfigured);
        }
        endpoint.set_path("/auth/v1/oauth/token");
        let mut key = HeaderValue::from_str(key).map_err(|_| SignInError::NotConfigured)?;
        key.set_sensitive(true);
        Ok(Self {
            client: http_client(&endpoint).map_err(|_| SignInError::Unavailable)?,
            endpoint,
            key,
            client_id: client_id.to_owned(),
        })
    }

    /// Separate builds must never send an existing session to a different
    /// project or client. Rotating a publishable key keeps the same session.
    pub fn os_store(&self) -> Result<Box<dyn super::SessionStore>, SignInError> {
        let scope = format!("{}\0{}", self.endpoint, self.client_id);
        super::store::os_store(&blake3::hash(scope.as_bytes()).to_hex())
    }

    async fn post(&self, fields: &[(&str, &str)]) -> Result<Tokens, SignInError> {
        let body = form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &self.client_id)
            .extend_pairs(fields.iter().copied())
            .finish();
        let mut response = self
            .client
            .post(self.endpoint.clone())
            .header("apikey", self.key.clone())
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .timeout(Duration::from_secs(20))
            .body(body)
            .send()
            .await
            .map_err(failed)?;
        match response.status() {
            StatusCode::BAD_REQUEST => return Err(SignInError::Rejected),
            StatusCode::OK => {}
            _ => return Err(SignInError::Unavailable),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            if bytes.len() + chunk.len() > 64 * 1024 {
                return Err(SignInError::Unavailable);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| SignInError::Unavailable)
    }
}

fn failed(error: reqwest::Error) -> SignInError {
    match net::failure(&error) {
        net::Failure::Offline => SignInError::Offline,
        net::Failure::ClockWrong => SignInError::ClockWrong,
    }
}

impl SignIn for Supabase {
    fn client_id(&self) -> &str {
        &self.client_id
    }

    async fn exchange(
        &self,
        code: &str,
        verifier: &str,
        redirect: &str,
    ) -> Result<Tokens, SignInError> {
        self.post(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect),
            ("code_verifier", verifier),
        ])
        .await
    }

    async fn refresh(&self, refresh_token: &str) -> Result<Tokens, SignInError> {
        self.post(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ])
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn requires_a_bare_https_or_loopback_origin() {
        for good in [
            "https://example.org",
            "http://localhost:5173",
            "http://127.0.0.1:54321",
            "http://[::1]:54321",
        ] {
            assert!(Supabase::new(good, "test", "hub").is_ok());
        }
        for bad in [
            "",
            "http://example.org",
            "http://localhost.example.org",
            "http://127.0.0.1@example.org",
            "http://192.168.1.1",
            "http://[::2]",
            "http://localhost:5173/path",
            "https://example.org/path",
            "https://name@example.org",
            "https://example.org?query",
        ] {
            assert!(matches!(
                Supabase::new(bad, "test", "hub"),
                Err(SignInError::NotConfigured)
            ));
        }
        assert!(Supabase::new("https://example.org", "", "hub").is_err());
        assert!(Supabase::new("https://example.org", "test", "").is_err());
    }

    async fn serve(listener: &TcpListener, status: &str, response: &str) -> String {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut byte = [0];
        while !buf.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.unwrap();
            buf.push(byte[0]);
        }
        let headers = String::from_utf8(buf).unwrap().to_ascii_lowercase();
        assert!(headers.starts_with("post /auth/v1/oauth/token http/1.1\r\n"));
        assert!(headers.contains("apikey: public-test\r\n"));
        assert!(headers.contains("content-type: application/x-www-form-urlencoded\r\n"));
        let len = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0; len];
        stream.read_exact(&mut body).await.unwrap();
        let reply = format!(
            "HTTP/1.1 {status}\r\nLocation: /unexpected\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}",
            response.len()
        );
        stream.write_all(reply.as_bytes()).await.unwrap();
        String::from_utf8(body).unwrap()
    }

    #[tokio::test]
    async fn token_forms_rotation_and_error_mapping() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = Supabase::new(
            &format!("http://{}", listener.local_addr().unwrap()),
            "public-test",
            "hub",
        )
        .unwrap();
        let response = serde_json::json!({
            "access_token": format!("access-{}", 1),
            "refresh_token": format!("refresh+{}", 1),
            "expires_in": 3600,
            "token_type": "bearer"
        })
        .to_string();
        let (tokens, form) = tokio::join!(
            provider.exchange("a&b", "test", "http://127.0.0.1:47621/callback"),
            serve(&listener, "200 OK", &response)
        );
        assert_eq!(
            form,
            "client_id=hub&grant_type=authorization_code&code=a%26b&redirect_uri=http%3A%2F%2F127.0.0.1%3A47621%2Fcallback&code_verifier=test"
        );
        let tokens = tokens.unwrap();
        for (status, expected) in [
            ("400 Bad Request", SignInError::Rejected),
            ("503 Unavailable", SignInError::Unavailable),
            ("307 Temporary Redirect", SignInError::Unavailable),
            ("200 OK", SignInError::Unavailable),
        ] {
            let (result, form) = tokio::join!(
                provider.refresh(&tokens.refresh_token),
                serve(&listener, status, "malformed")
            );
            assert_eq!(
                form,
                "client_id=hub&grant_type=refresh_token&refresh_token=refresh%2B1"
            );
            assert_eq!(result.err(), Some(expected));
        }
        drop(listener);
        let result = provider.refresh(&tokens.refresh_token).await;
        assert_eq!(result.err(), Some(SignInError::Offline));
    }
}
