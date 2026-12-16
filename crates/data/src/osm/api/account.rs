//! Public-client authorization code flow. The browser shows a one-use code.
//! Neither verifier nor token is serializable or included in diagnostic output.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::io::Read;
const REDIRECT: &str = "urn:ietf:wg:oauth:2.0:oob";

pub struct Authorization {
    client: String,
    verifier: String,
}

pub struct Account(pub(super) String);

impl Authorization {
    pub fn begin(client: &str) -> Result<(Self, String), String> {
        let client = client.trim();
        if client.is_empty() || client.len() > 256 || !client.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) {
            return Err("Enter the public client ID of your OpenStreetMap OAuth application".into());
        }
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| "Cannot generate a secure OAuth verifier")?;
        let verifier = URL_SAFE_NO_PAD.encode(bytes);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = url::Url::parse("https://www.openstreetmap.org/oauth2/authorize").map_err(|_| "Invalid authorization endpoint")?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", client),
            ("redirect_uri", REDIRECT),
            ("scope", "write_api"),
            ("response_type", "code"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        Ok((Self { client: client.into(), verifier }, url.into()))
    }

    pub fn exchange(self, code: &str) -> Result<Account, String> {
        self.exchange_at(super::client(), "https://www.openstreetmap.org/oauth2/token", code)
    }

    pub(super) fn exchange_at(self, agent: &ureq::Agent, endpoint: &str, code: &str) -> Result<Account, String> {
        let mut r = agent
            .post(endpoint)
            .send_form([
                ("grant_type", "authorization_code"),
                ("client_id", &self.client),
                ("redirect_uri", REDIRECT),
                ("code", code.trim()),
                ("code_verifier", &self.verifier),
            ])
            .map_err(|_| "OSM sign-in request failed")?;
        if r.status().as_u16() != 200 {
            return Err(format!("OSM sign-in failed (HTTP {})", r.status().as_u16()));
        }
        let mut bytes = Vec::new();
        r.body_mut().as_reader().take(16385).read_to_end(&mut bytes).map_err(|_| "Incomplete token response")?;
        if bytes.len() > 16384 {
            return Err("Oversized token response".into());
        }
        let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid token response")?;
        if !json["token_type"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("bearer"))
            || json["scope"].as_str().is_some_and(|s| !s.split_whitespace().any(|scope| scope == "write_api"))
        {
            return Err("Missing OSM editing permission".into());
        }
        let token = json["access_token"]
            .as_str()
            .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_graphic()))
            .ok_or("Missing access token")?;
        Ok(Account(format!("Bearer {token}")))
    }
}
