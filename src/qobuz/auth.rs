use std::collections::HashSet;
use std::sync::LazyLock;

use base64::Engine as _;
use regex::Regex;
use serde::Deserialize;

use super::client::Client;
use super::types::{PersistedCredentials, QobuzError, Result, Status, WEB_PLAYER_LOGIN, md5_hex};

static RE_BUNDLE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<script src="(/resources/\d+\.\d+\.\d+-[a-z]\d+/bundle\.js)"></script>"#).unwrap()
});
static RE_APP_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"production:\{api:\{appId:"(\d+)",appSecret:"([^"]*)""#).unwrap()
});
static RE_SEED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[a-z]\.initialSeed\("([\w=]+)",window\.utimezone\.([a-z]+)\)"#).unwrap()
});
static RE_PRIVATE_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"authenticate\(\{privateKey:"([^"]+)""#).unwrap());

#[derive(Deserialize)]
struct OAuthResp {
    #[serde(default)]
    token: String,
}

#[derive(Deserialize)]
struct LoginUserSub {
    #[serde(default)]
    offer: String,
}

#[derive(Deserialize)]
struct LoginUser {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    login: String,
    #[serde(default)]
    subscription: Option<LoginUserSub>,
}

#[derive(Deserialize)]
struct LoginResp {
    #[serde(default)]
    user: Option<LoginUser>,
    #[serde(default)]
    user_auth_token: String,
}

impl Client {
    pub async fn oauth_url(&self, callback_url: &str) -> Result<String> {
        self.ensure_app_credentials().await?;
        let app_id = self.app_id();
        let mut u =
            url::Url::parse("https://www.qobuz.com/signin/oauth").expect("valid oauth base url");
        u.query_pairs_mut()
            .append_pair("ext_app_id", &app_id)
            .append_pair("redirect_url", callback_url);
        Ok(u.to_string())
    }

    pub async fn exchange_oauth_code(&self, code: &str) -> Result<Status> {
        let credentials = self.prepare_exchange_oauth_code(code).await?;
        Ok(self.apply_login(credentials))
    }

    pub(crate) async fn prepare_exchange_oauth_code(
        &self,
        code: &str,
    ) -> Result<PersistedCredentials> {
        let code = code.trim();
        if code.is_empty() {
            return Err(QobuzError::Other("missing OAuth authorization code".into()));
        }
        self.ensure_app_credentials().await?;
        let mut private_key = self.private_key();
        if private_key.is_empty()
            && let Ok((app_id, secrets, pk)) = self.discover_web_player_credentials().await
            && !pk.is_empty()
        {
            self.set_discovered_app_credentials(app_id, secrets, pk.clone());
            private_key = pk;
        }
        if private_key.is_empty() {
            return Err(QobuzError::Other(
                "qobuz OAuth private_key was not found in web player bundle".into(),
            ));
        }

        let resp: OAuthResp = self
            .get_json(
                "/oauth/callback",
                &[("code", code), ("private_key", &private_key)],
                false,
            )
            .await
            .map_err(|e| QobuzError::Other(format!("qobuz oauth exchange failed: {e}")))?;
        if resp.token.trim().is_empty() {
            return Err(QobuzError::Other(
                "qobuz oauth exchange returned empty token".into(),
            ));
        }
        self.prepare_login_with_token(&resp.token).await
    }

    pub async fn login_with_token(&self, token: &str) -> Result<Status> {
        let credentials = self.prepare_login_with_token(token).await?;
        Ok(self.apply_login(credentials))
    }

    pub(crate) async fn prepare_login_with_token(
        &self,
        token: &str,
    ) -> Result<PersistedCredentials> {
        let token = token.trim();
        if token.is_empty() {
            return Err(QobuzError::Other("user_auth_token is required".into()));
        }
        self.ensure_app_credentials().await?;

        let resp: LoginResp = self
            .post_form_json_with_token("/user/login", &[("extra", "partner")], token)
            .await
            .map_err(|e| QobuzError::Other(format!("qobuz token validation failed: {e}")))?;

        let (name, sub) = extract_user_info(resp.user);
        let final_token = if resp.user_auth_token.is_empty() {
            token.to_string()
        } else {
            resp.user_auth_token
        };
        Ok(PersistedCredentials {
            auth_token: final_token,
            user_name: name,
            subscription: sub,
            ..self.export_credentials()
        })
    }

    /// The provider-issued token may be restored; never store the supplied password.
    pub async fn login_library_session(
        &self,
        catalog: &crate::library::Catalog,
        email: &str,
        password: &str,
    ) -> Result<Status> {
        let credentials = self.prepare_login(email, password).await?;
        self.commit_library_session(catalog, Some(credentials))
            .map_err(|e| QobuzError::Other(format!("failed to commit Qobuz login: {e}")))
    }

    pub async fn login(&self, email: &str, password: &str) -> Result<Status> {
        let credentials = self.prepare_login(email, password).await?;
        Ok(self.apply_login(credentials))
    }

    pub(crate) async fn prepare_login(
        &self,
        email: &str,
        password: &str,
    ) -> Result<PersistedCredentials> {
        let email = email.trim();
        if email.is_empty() || password.is_empty() {
            return Err(QobuzError::Other("email and password are required".into()));
        }
        self.ensure_app_credentials().await?;
        let pw_hash = md5_hex(password);
        let resp: LoginResp = self
            .get_json(
                "/user/login",
                &[("email", email), ("password", &pw_hash)],
                false,
            )
            .await
            .map_err(|e| QobuzError::Other(format!("qobuz login failed: {e}")))?;
        if resp.user_auth_token.is_empty() {
            return Err(QobuzError::Other(
                "qobuz login returned empty auth token".into(),
            ));
        }
        let (name, sub) = extract_user_info(resp.user);
        Ok(PersistedCredentials {
            auth_token: resp.user_auth_token,
            user_name: name,
            subscription: sub,
            ..self.export_credentials()
        })
    }

    pub(crate) async fn ensure_app_credentials(&self) -> Result<()> {
        let (have_id, have_secret) = self.has_app_credentials();
        if have_id && have_secret {
            return Ok(());
        }
        if have_id != have_secret {
            return Err(QobuzError::Other(
                "both QOBUZ_APP_ID and QOBUZ_APP_SECRET must be set together (or omit both for auto-discovery)".into(),
            ));
        }
        let (app_id, secrets, priv_key) = self
            .discover_web_player_credentials()
            .await
            .map_err(|e| {
                QobuzError::Other(format!(
                    "could not auto-discover Qobuz web player credentials (set QOBUZ_APP_ID & QOBUZ_APP_SECRET manually): {e}"
                ))
            })?;
        self.set_discovered_app_credentials(app_id, secrets, priv_key);
        Ok(())
    }

    async fn discover_web_player_credentials(&self) -> Result<(String, Vec<String>, String)> {
        let html = self.fetch_text(WEB_PLAYER_LOGIN).await?;
        let bundle_path = RE_BUNDLE_PATH
            .captures(&html)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
            .ok_or_else(|| {
                QobuzError::Other("bundle.js path not found on play.qobuz.com/login".into())
            })?;
        let bundle_body = self
            .fetch_text(&format!("https://play.qobuz.com{bundle_path}"))
            .await?;

        let id_caps = RE_APP_ID
            .captures(&bundle_body)
            .ok_or_else(|| QobuzError::Other("app_id not found in Qobuz web bundle".into()))?;
        let app_id = id_caps[1].to_string();
        let literal_secret = id_caps
            .get(2)
            .map(|m| m.as_str().trim().to_string())
            .unwrap_or_default();

        let private_key = RE_PRIVATE_KEY
            .captures(&bundle_body)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();

        let mut seen = HashSet::new();
        let mut secrets = Vec::new();
        let mut add_secret = |s: String| {
            if !s.is_empty() && seen.insert(s.clone()) {
                secrets.push(s);
            }
        };

        for caps in RE_SEED.captures_iter(&bundle_body) {
            let seed = &caps[1];
            let tz = &caps[2];
            let mut chars = tz.chars();
            let Some(first) = chars.next() else { continue };
            let tz_title = format!("{}{}", first.to_ascii_uppercase(), chars.as_str());
            let pat = format!(
                r#"name:"\w+/{}",info:"([\w=]+)",extras:"([\w=]+)""#,
                regex::escape(&tz_title)
            );
            let Ok(info_re) = Regex::new(&pat) else {
                continue;
            };
            let Some(im) = info_re.captures(&bundle_body) else {
                continue;
            };
            let combined = format!("{seed}{}{}", &im[1], &im[2]);
            if combined.len() <= 44 {
                continue;
            }
            let Some(b64) = combined.get(..combined.len() - 44) else {
                continue;
            };
            if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64)
                && !decoded.is_empty()
                && let Ok(s) = String::from_utf8(decoded)
            {
                add_secret(s);
            }
        }
        add_secret(literal_secret);

        if secrets.is_empty() {
            return Err(QobuzError::Other(
                "no signing secrets extracted from Qobuz web bundle".into(),
            ));
        }
        Ok((app_id, secrets, private_key))
    }
}

fn extract_user_info(user: Option<LoginUser>) -> (String, String) {
    let Some(u) = user else {
        return (String::new(), String::new());
    };
    let name = if !u.display_name.is_empty() {
        u.display_name
    } else {
        u.login
    };
    let sub = u.subscription.map(|s| s.offer).unwrap_or_default();
    (name, sub)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qobuz::client::{Client, Config};
    use crate::qobuz::types::QobuzError;
    use axum::Router;
    use axum::extract::Query;
    use axum::http::HeaderMap;
    use axum::routing::{get, post};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    async fn spawn_mock(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), srv)
    }

    fn client(base: &str) -> Arc<Client> {
        Client::new(Config {
            base_url: base.into(),
            app_id: "100".into(),
            app_secret: "sec".into(),
            ..Default::default()
        })
    }

    #[test]
    fn extract_user_info_prefers_display_name_then_login() {
        let user = LoginUser {
            display_name: "Jane".into(),
            login: "jane@example.com".into(),
            subscription: Some(LoginUserSub {
                offer: "artist".into(),
            }),
        };
        assert_eq!(
            extract_user_info(Some(user)),
            ("Jane".into(), "artist".into())
        );

        let no_display = LoginUser {
            display_name: String::new(),
            login: "jdoe".into(),
            subscription: None,
        };
        assert_eq!(
            extract_user_info(Some(no_display)),
            ("jdoe".into(), String::new())
        );
        assert_eq!(extract_user_info(None), (String::new(), String::new()));
    }

    #[tokio::test]
    async fn ensure_app_credentials_requires_id_and_secret_together() {
        let half = Client::new(Config {
            app_id: "100".into(),
            ..Default::default()
        });
        let err = half.ensure_app_credentials().await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg) if msg.contains("must be set together")));
    }

    #[tokio::test]
    async fn oauth_url_encodes_app_id_and_redirect_without_network() {
        let c = Client::new(Config {
            app_id: "42".into(),
            app_secret: "sec".into(),
            ..Default::default()
        });
        let url = c.oauth_url("http://localhost/cb").await.unwrap();
        assert!(url.starts_with("https://www.qobuz.com/signin/oauth?"));
        assert!(url.contains("ext_app_id=42"));
        assert!(url.contains("redirect_url="));
    }

    #[tokio::test]
    async fn exchange_oauth_code_rejects_blank_code_before_any_http() {
        let c = Client::new(Config::default());
        let err = c.exchange_oauth_code("  ").await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg) if msg.contains("missing OAuth")));
    }

    #[tokio::test]
    async fn login_rejects_blank_credentials_without_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/user/login",
            get(move || async move {
                hits_c.fetch_add(1, Ordering::SeqCst);
                axum::Json(serde_json::json!({}))
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        let err = c.login(" ", "pw").await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg) if msg.contains("required")));
        assert!(c.login("a@b.c", "").await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn login_sends_md5_hashed_password_and_applies_session() {
        let seen: Arc<Mutex<Option<HashMap<String, String>>>> = Arc::new(Mutex::new(None));
        let seen_c = Arc::clone(&seen);
        let app = Router::new().route(
            "/user/login",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let seen_c = Arc::clone(&seen_c);
                async move {
                    *seen_c.lock().unwrap() = Some(q);
                    axum::Json(serde_json::json!({
                        "user_auth_token": "tok_new",
                        "user": {
                            "display_name": "Test User",
                            "subscription": {"offer": "artist"}
                        }
                    }))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        let st = c.login("  user@example.com ", "s3cret").await.unwrap();
        assert!(st.authenticated);
        assert_eq!(st.user_name, "Test User");
        assert_eq!(st.subscription, "artist");

        let q = seen.lock().unwrap().clone().unwrap();
        assert_eq!(q["email"], "user@example.com");
        assert_eq!(q["password"], md5_hex("s3cret"));
        assert_eq!(q["app_id"], "100");
        srv.abort();
    }

    #[tokio::test]
    async fn login_rejects_response_without_auth_token() {
        let app = Router::new().route(
            "/user/login",
            get(|| async { axum::Json(serde_json::json!({"user": {"display_name": "x"}})) }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let err = c.login("a@b.c", "pw").await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg) if msg.contains("empty auth token")));
        srv.abort();
    }

    #[tokio::test]
    async fn login_with_token_validates_and_keeps_supplied_token_as_fallback() {
        let token_seen: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let token_c = Arc::clone(&token_seen);
        let app = Router::new().route(
            "/user/login",
            post(move |headers: HeaderMap| {
                let token_c = Arc::clone(&token_c);
                async move {
                    *token_c.lock().unwrap() = headers
                        .get("x-user-auth-token")
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    // Response omits user_auth_token; user has only a login name.
                    axum::Json(serde_json::json!({
                        "user": {"display_name": "", "login": "jdoe"}
                    }))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        let st = c.login_with_token(" tok_x ").await.unwrap();
        assert!(st.authenticated);
        assert_eq!(st.user_name, "jdoe");
        assert_eq!(st.subscription, "");
        assert_eq!(token_seen.lock().unwrap().as_deref(), Some("tok_x"));
        assert_eq!(c.export_credentials().auth_token, "tok_x");
        srv.abort();
    }

    #[tokio::test]
    async fn login_with_token_maps_rejected_token_to_validation_error() {
        let app = Router::new().route(
            "/user/login",
            post(|| async { (axum::http::StatusCode::UNAUTHORIZED, "bad token") }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let err = c.login_with_token("").await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg) if msg.contains("required")));
        let err = c.login_with_token("tok").await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg)
            if msg.contains("token validation failed") && msg.contains("not authenticated")));
        srv.abort();
    }
}
