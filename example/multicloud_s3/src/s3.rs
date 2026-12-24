//! SigV4 署名と reqwest だけで動く最小の S3 互換クライアント
//!
//! 実行環境に依存する分岐はない。S3 / R2 などの違いは [`S3Config`] だけで吸収する。

use bytes::Bytes;
use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::Method;
use sha2::{Digest, Sha256};

/// body の SHA-256 計算を省く。改ざん検知は TLS に任せるため HTTPS で使うこと
const UNSIGNED: &str = "UNSIGNED-PAYLOAD";

pub struct S3Config {
    /// スキーム付き・末尾スラッシュなし (例: `https://s3.ap-northeast-1.amazonaws.com`)
    pub endpoint: String,
    /// R2 の場合は `auto`
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    /// Lambda の実行ロールなど、一時認証情報を使う場合に必要
    pub session_token: Option<String>,
}

fn hmac(key: &[u8], message: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn uri_encode(value: &str, keep_slash: bool) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b'/' if keep_slash => "/".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn now() -> String {
    Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

impl S3Config {
    fn host(&self) -> &str {
        self.endpoint
            .split_once("://")
            .map_or(self.endpoint.as_str(), |(_, host)| host)
    }

    fn path(&self, key: &str) -> String {
        format!("/{}/{}", self.bucket, uri_encode(key, true))
    }

    fn scope(&self, amz_date: &str) -> String {
        format!("{}/{}/s3/aws4_request", &amz_date[..8], self.region)
    }

    fn signature(&self, amz_date: &str, canonical_request: &str) -> String {
        let secret = format!("AWS4{}", self.secret_access_key);
        let key = [&amz_date[..8], self.region.as_str(), "s3", "aws4_request"]
            .iter()
            .fold(secret.into_bytes(), |key, part| hmac(&key, part));
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{}\n{}",
            self.scope(amz_date),
            hex::encode(Sha256::digest(canonical_request))
        );
        hex::encode(hmac(&key, &string_to_sign))
    }

    fn presign_at(&self, method: &str, key: &str, expires_secs: u32, amz_date: &str) -> String {
        let path = self.path(key);
        let credential = format!("{}/{}", self.access_key_id, self.scope(amz_date));
        let token = self.session_token.as_ref().map_or(String::new(), |token| {
            format!("&X-Amz-Security-Token={}", uri_encode(token, false))
        });
        // 署名対象のクエリはパラメータ名の昇順でなければならない
        let query = format!(
            "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={}&X-Amz-Date={amz_date}\
             &X-Amz-Expires={expires_secs}{token}&X-Amz-SignedHeaders=host",
            uri_encode(&credential, false)
        );
        let canonical = format!(
            "{method}\n{path}\n{query}\nhost:{}\n\nhost\n{UNSIGNED}",
            self.host()
        );
        let signature = self.signature(amz_date, &canonical);
        format!(
            "{}{path}?{query}&X-Amz-Signature={signature}",
            self.endpoint
        )
    }

    /// クライアントが S3 と直接やり取りするための署名付き URL を発行する
    pub fn presign(&self, method: &str, key: &str, expires_secs: u32) -> String {
        self.presign_at(method, key, expires_secs, &now())
    }

    fn signed_headers_at(
        &self,
        method: &str,
        key: &str,
        amz_date: &str,
    ) -> Vec<(&'static str, String)> {
        let mut headers = vec![
            ("x-amz-content-sha256", UNSIGNED.to_string()),
            ("x-amz-date", amz_date.to_string()),
        ];
        if let Some(token) = &self.session_token {
            headers.push(("x-amz-security-token", token.clone()));
        }

        let mut canonical_headers = format!("host:{}\n", self.host());
        let mut names = "host".to_string();
        for (name, value) in &headers {
            canonical_headers.push_str(&format!("{name}:{value}\n"));
            names.push_str(&format!(";{name}"));
        }
        let canonical = format!(
            "{method}\n{}\n\n{canonical_headers}\n{names}\n{UNSIGNED}",
            self.path(key)
        );
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={names}, Signature={}",
            self.access_key_id,
            self.scope(amz_date),
            self.signature(amz_date, &canonical)
        );
        headers.push(("authorization", authorization));
        headers
    }

    pub async fn send(
        &self,
        method: Method,
        key: &str,
        body: Bytes,
    ) -> reqwest::Result<(u16, Bytes)> {
        let url = format!("{}{}", self.endpoint, self.path(key));
        let headers = self.signed_headers_at(method.as_str(), key, &now());
        let has_body = method == Method::PUT;
        let mut request = reqwest::Client::new().request(method, url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if has_body {
            // 空の body では自動で付かず、S3 が 411 を返すため明示する
            request = request.header("content-length", body.len()).body(body);
        }
        let response = request.send().await?;
        Ok((response.status().as_u16(), response.bytes().await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 期待値は botocore の S3SigV4QueryAuth / S3SigV4Auth で生成したもの
    const DATE: &str = "20261223T000000Z";
    const KEY: &str = "dir/日本語 +&.txt";

    fn config(session_token: Option<&str>) -> S3Config {
        S3Config {
            endpoint: "https://s3.ap-northeast-1.amazonaws.com".into(),
            region: "ap-northeast-1".into(),
            bucket: "my-bucket".into(),
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "secretexample".into(),
            session_token: session_token.map(Into::into),
        }
    }

    fn header_signature(config: &S3Config) -> String {
        let headers = config.signed_headers_at("GET", KEY, DATE);
        let (_, authorization) = headers.last().unwrap();
        authorization.split("Signature=").nth(1).unwrap().into()
    }

    #[test]
    fn presigned_url_matches_botocore() {
        for (token, expected) in [
            (
                None,
                "05073bd36074facaf29b342319ef9012e38795db329818c21933788c48965a20",
            ),
            (
                Some("to/ken+=="),
                "de35d98b8aa665db20ce4dd1c218722edda71b3f5818a4d9f763bcf552661de3",
            ),
        ] {
            let url = config(token).presign_at("GET", KEY, 600, DATE);
            assert_eq!(url.split("X-Amz-Signature=").nth(1), Some(expected));
        }
    }

    #[test]
    fn header_signature_matches_botocore() {
        assert_eq!(
            header_signature(&config(None)),
            "59134c4616aefed5e40887f5a7b66ce026f9297912a6135b927e093c169fec8b"
        );
        assert_eq!(
            header_signature(&config(Some("to/ken+=="))),
            "7306eee6957f3e46ce14f00cf250d0786077a318b2989b86de9cec847d26f553"
        );
    }

    /// リクエストを 1 件だけ受けて `response` を返し、受け取ったヘッダー部を返すサーバー
    async fn serve_once(response: Vec<u8>) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let request = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            while !received.windows(4).any(|w| w == b"\r\n\r\n") {
                assert_ne!(socket.read_buf(&mut received).await.unwrap(), 0);
            }
            socket.write_all(&response).await.unwrap();
            String::from_utf8_lossy(&received).to_lowercase()
        });
        (endpoint, request)
    }

    #[tokio::test]
    async fn empty_put_sends_content_length() {
        let (endpoint, request) =
            serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()).await;
        let config = S3Config {
            endpoint,
            ..config(None)
        };
        let (status, _) = config
            .send(Method::PUT, "empty", Bytes::new())
            .await
            .unwrap();
        assert_eq!(status, 200);
        let request = request.await.unwrap();
        assert_eq!(request.matches("content-length: 0\r\n").count(), 1);
    }

    #[tokio::test]
    async fn gzip_object_is_decoded_like_workers() {
        // `hello gzip` を gzip 圧縮したもの
        let body: &[u8] = &[
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0xcb, 0x48, 0xcd, 0xc9,
            0xc9, 0x57, 0x48, 0xaf, 0xca, 0x2c, 0x00, 0x00, 0x19, 0x6a, 0xd2, 0xdf, 0x0a, 0x00,
            0x00, 0x00,
        ];
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        let (endpoint, _request) = serve_once(response).await;
        let config = S3Config {
            endpoint,
            ..config(None)
        };
        let (_, body) = config.send(Method::GET, "gz", Bytes::new()).await.unwrap();
        assert_eq!(body, "hello gzip");
    }
}
